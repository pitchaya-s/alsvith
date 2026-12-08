use std::{
    env, fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
};

#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use tempfile::TempDir;
use tokio::process::Command;

const MAX_COPY_BYTES: usize = 64 * 1024;
// Match the composer's interactive editing limit.
const MAX_DRAFT_BYTES: usize = 256 * 1024;
const EDITOR_ENV: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "TERM",
    "COLORTERM",
    "TERMINFO",
    "TERMINFO_DIRS",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "LC_MESSAGES",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "XDG_STATE_HOME",
    "XDG_RUNTIME_DIR",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "DBUS_SESSION_BUS_ADDRESS",
    #[cfg(windows)]
    "SystemRoot",
    #[cfg(windows)]
    "USERPROFILE",
    #[cfg(windows)]
    "APPDATA",
    #[cfg(windows)]
    "LOCALAPPDATA",
    #[cfg(windows)]
    "TEMP",
    #[cfg(windows)]
    "TMP",
];

/// Sends explicitly selected text through the caller's terminal writer.
/// The terminal decides whether to honor the clipboard write.
pub(crate) fn copy(writer: &mut impl Write, text: &str) -> Result<()> {
    if text.is_empty() {
        return Ok(());
    }
    ensure!(
        text.len() <= MAX_COPY_BYTES,
        "Clipboard selection exceeds the {MAX_COPY_BYTES}-byte limit"
    );

    let mut frame = String::from("\x1b]52;c;");
    STANDARD.encode_string(text, &mut frame);
    frame.push_str("\x1b\\");
    writer
        .write_all(frame.as_bytes())
        .context("Could not write OSC 52 to the terminal")?;
    writer.flush().context("Could not flush the terminal")
}

/// Edits a private draft using trusted user configuration and the restored terminal.
/// The caller should keep the original in memory until this returns successfully.
/// Once staged, the draft survives errors and cancellation in a `alsvith-draft-*` directory.
pub(crate) async fn edit(
    text: String,
    command: Option<Vec<String>>,
    filename: &'static str,
) -> Result<String> {
    ensure!(
        text.len() <= MAX_DRAFT_BYTES,
        "Draft exceeds the {MAX_DRAFT_BYTES}-byte editor limit"
    );
    let argv = editor_argv(command)?;
    let (program, args) = argv.split_first().context("Editor argv is empty")?;
    let search_path: Vec<_> = env::var_os("PATH")
        .iter()
        .flat_map(env::split_paths)
        .filter(|dir| dir.is_absolute())
        .collect();
    let mut editor = Command::new(editor_program(program, &search_path)?);
    editor
        .args(args)
        .env_clear()
        .env("PATH", env::join_paths(search_path)?)
        .envs(
            EDITOR_ENV
                .iter()
                .filter_map(|&name| env::var_os(name).map(|value| (name, value))),
        )
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);

    let mut directory = tokio::task::spawn_blocking(move || create_draft(&text, filename))
        .await
        .context("Could not prepare the editor draft")??;
    // Once handed off, the draft survives editor failure and a dropped future.
    directory.disable_cleanup(true);
    let result = edit_draft(editor, directory.path(), filename).await;
    if result.is_ok() {
        directory.disable_cleanup(false);
    }
    result.with_context(|| format!("Editor draft recovery directory is {:?}", directory.path()))
}

fn editor_argv(configured: Option<Vec<String>>) -> Result<Vec<String>> {
    if let Some(argv) = configured {
        return Ok(argv);
    }
    for name in ["VISUAL", "EDITOR"] {
        if let Some(value) = env::var_os(name) {
            let value = value.to_str().with_context(|| {
                format!("{name} must be UTF-8. Use a configured editor argv for complex arguments")
            })?;
            if !value.trim_matches([' ', '\t']).is_empty() {
                return parse_editor_env(name, value);
            }
        }
    }
    bail!("Set VISUAL or EDITOR, or configure an editor argv")
}

fn parse_editor_env(name: &str, value: &str) -> Result<Vec<String>> {
    ensure!(
        !value.contains(['\'', '"', '|', '&', ';', '<', '>', '$', '`', '(', ')'])
            && !value.chars().any(|ch| ch.is_control() && ch != '\t'),
        "{name} must contain a program and simple whitespace-separated arguments. Use a configured editor argv for complex arguments"
    );
    Ok(value.split_ascii_whitespace().map(str::to_owned).collect())
}

fn editor_program(program: &str, search_path: &[PathBuf]) -> Result<PathBuf> {
    let path = Path::new(program);
    ensure!(
        path.is_absolute() || path.file_name() == Some(path.as_os_str()),
        "Use an absolute editor path or a program name from PATH"
    );
    #[cfg(windows)]
    let windows_path = match path.extension() {
        None => path.with_extension("exe"),
        Some(ext) if ext.eq_ignore_ascii_case("exe") => path.to_path_buf(),
        Some(_) => bail!("Use an editor .exe on Windows"),
    };
    #[cfg(windows)]
    let path = windows_path.as_path();

    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    search_path
        .iter()
        .map(|dir| dir.join(path))
        .find(|candidate| {
            fs::metadata(candidate).is_ok_and(|meta| {
                #[cfg(unix)]
                if meta.permissions().mode() & 0o111 == 0 {
                    return false;
                }
                meta.is_file()
            })
        })
        .with_context(|| format!("Editor {program:?} was not found on an absolute PATH directory"))
}

fn create_draft(text: &str, filename: &str) -> Result<TempDir> {
    let parent = env::temp_dir();
    ensure!(
        parent.is_absolute(),
        "The temporary directory must be an absolute path"
    );
    let mut builder = tempfile::Builder::new();
    builder.prefix("alsvith-draft-");
    #[cfg(unix)]
    builder.permissions(fs::Permissions::from_mode(0o700));
    let directory = builder
        .tempdir_in(parent)
        .context("Could not create a private editor directory")?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut draft = options
        .open(directory.path().join(filename))
        .context("Could not create the editor draft")?;
    draft
        .write_all(text.as_bytes())
        .context("Could not write the editor draft")?;
    Ok(directory)
}

async fn edit_draft(mut editor: Command, directory: &Path, filename: &str) -> Result<String> {
    let path = directory.join(filename);
    let status = editor
        .current_dir(directory)
        .arg(&path)
        .status()
        .await
        .context("Could not run the external editor")?;
    ensure!(status.success(), "External editor exited with {status}");

    tokio::task::spawn_blocking(move || read_draft(&path))
        .await
        .context("Could not read the edited draft")?
}

fn read_draft(path: &Path) -> Result<String> {
    let metadata = fs::symlink_metadata(path).context("Could not find the edited draft")?;
    ensure!(
        metadata.is_file(),
        "The edited draft must be a regular file"
    );
    ensure!(
        metadata.len() <= MAX_DRAFT_BYTES as u64,
        "Edited draft exceeds the {MAX_DRAFT_BYTES}-byte limit"
    );

    let file = fs::File::open(path).context("Could not open the edited draft")?;
    let opened = file
        .metadata()
        .context("Could not inspect the edited draft")?;
    ensure!(opened.is_file(), "The edited draft must be a regular file");
    #[cfg(unix)]
    ensure!(
        opened.nlink() == 1 && opened.dev() == metadata.dev() && opened.ino() == metadata.ino(),
        "The edited draft was linked or replaced while being read"
    );
    let mut bytes = Vec::new();
    file.take(MAX_DRAFT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .context("Could not read the edited draft")?;
    ensure!(
        bytes.len() <= MAX_DRAFT_BYTES,
        "Edited draft exceeds the {MAX_DRAFT_BYTES}-byte limit"
    );
    String::from_utf8(bytes).context("The edited draft must be UTF-8")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_frames_only_base64_and_bounds_utf8_bytes() {
        let mut output = Vec::new();
        copy(&mut output, "é\n\x1b\x07").unwrap();
        assert_eq!(output, b"\x1b]52;c;w6kKGwc=\x1b\\");

        output.clear();
        copy(&mut output, "").unwrap();
        let boundary = "é".repeat(MAX_COPY_BYTES / 2);
        assert!(copy(&mut output, &(boundary.clone() + "x")).is_err());
        assert!(output.is_empty());

        copy(&mut output, &boundary).unwrap();
        assert_eq!(output.len(), 9 + 4 * MAX_COPY_BYTES.div_ceil(3));
        assert_eq!(
            STANDARD.decode(&output[7..output.len() - 2]).unwrap(),
            boundary.as_bytes()
        );
    }

    #[test]
    fn editor_env_accepts_simple_argv() {
        assert_eq!(
            parse_editor_env("VISUAL", " code\t--wait ").unwrap(),
            ["code", "--wait"]
        );
        assert!(parse_editor_env("EDITOR", "'editor with spaces' --wait").is_err());
        assert!(parse_editor_env("EDITOR", "editor | another").is_err());
    }

    #[test]
    fn edited_draft_is_bounded_and_requires_utf8() {
        let boundary = "é".repeat(MAX_DRAFT_BYTES / 2);
        let directory = create_draft(&boundary, "draft.txt").unwrap();
        let path = directory.path().join("draft.txt");
        assert_eq!(read_draft(&path).unwrap(), boundary);
        fs::write(&path, boundary + "x").unwrap();
        assert!(read_draft(&path).unwrap_err().to_string().contains("limit"));
        fs::write(&path, [0xff]).unwrap();
        assert!(read_draft(&path).unwrap_err().to_string().contains("UTF-8"));
    }

    #[cfg(unix)]
    fn fixture_command(script: &str, record: &Path) -> Vec<String> {
        // The fixture explicitly chooses a shell as its executable.
        ["/bin/sh", "-c", script, "fixture", record.to_str().unwrap()]
            .into_iter()
            .map(str::to_owned)
            .collect()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn editor_round_trips_atomic_save_and_cleans_up() {
        let fixture = tempfile::tempdir().unwrap();
        let record = fixture.path().join("path with spaces");
        let argv = fixture_command(
            r#"set -eu
            printf '%s' "$2" > "$1"
            [ "$#" = 2 ] && [ "$2" -ef "./draft.txt" ] && [ "$(cat "$2")" = 'first é' ] || exit 2
            printf 'edited 🌱\n\n' > "$2.next"
            mv "$2.next" "$2""#,
            &record,
        );
        assert_eq!(
            edit("first é\n".to_owned(), Some(argv), "draft.txt")
                .await
                .unwrap(),
            "edited 🌱\n\n"
        );
        let draft = PathBuf::from(fs::read_to_string(record).unwrap());
        assert!(!draft.parent().unwrap().exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failed_editor_leaves_a_private_recovery_file() {
        let fixture = tempfile::tempdir().unwrap();
        let record = fixture.path().join("draft-path");
        let argv = fixture_command(
            r#"printf '%s' "$2" > "$1" && printf '%s' 'saved before failure' > "$2"; exit 7"#,
            &record,
        );
        let error = edit("original".to_owned(), Some(argv), "draft.txt")
            .await
            .unwrap_err();
        let draft = PathBuf::from(fs::read_to_string(record).unwrap());
        let directory = draft.parent().unwrap();
        let text = fs::read_to_string(&draft).unwrap();
        let file_mode = fs::metadata(&draft).unwrap().permissions().mode();
        let directory_mode = fs::metadata(directory).unwrap().permissions().mode();
        fs::remove_dir_all(directory).unwrap();
        assert_eq!(text, "saved before failure");
        assert_eq!(file_mode & 0o077, 0);
        assert_eq!(directory_mode & 0o077, 0);
        assert!(error.to_string().contains(&format!("{directory:?}")));
        assert!(format!("{error:#}").contains("exit status: 7"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancelling_edit_preserves_the_saved_draft() {
        use std::time::Duration;

        let fixture = tempfile::tempdir().unwrap();
        let record = fixture.path().join("draft-path");
        let argv = fixture_command(
            r#"set -eu
            printf 'saved before cancellation' > "$2"
            printf '%s' "$2" > "$1.next"
            mv "$1.next" "$1"
            exec sleep 30"#,
            &record,
        );
        let task = tokio::spawn(edit("original".to_owned(), Some(argv), "draft.txt"));
        let draft = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(path) = fs::read_to_string(&record) {
                    break PathBuf::from(path);
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        let draft = draft.unwrap();
        let text = fs::read_to_string(&draft).unwrap();
        fs::remove_dir_all(draft.parent().unwrap()).unwrap();
        assert_eq!(text, "saved before cancellation");
    }
}
