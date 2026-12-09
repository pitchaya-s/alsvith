//! The workspace's uncommitted changes, for `/diff`.

use std::{path::Path, process::Stdio};

use alsvith_local::config::DiffSettings;
use anyhow::{Context, Result, bail, ensure};
use tokio::process::Command;

/// The most untracked files shown.
const MAX_UNTRACKED: usize = 200;

/// The changes to show, with a title that counts the files.
pub(super) struct Changes {
    pub title: String,
    pub body: String,
}

/// Collects the changes in the workspace at `root`: Git's comparison of the working tree with
/// the last commit and the files Git does not track yet, or the output of the configured
/// command.
pub(super) async fn collect(settings: &DiffSettings, root: &Path) -> Result<Changes> {
    let body = match &settings.command {
        Some(argv) => {
            let (program, arguments) = argv.split_first().context("ui.diff.command is empty")?;
            let output = run(root, program, arguments.iter().map(String::as_str), &[0, 1]).await?;
            limited(output, settings.max_bytes)
        }
        None => git_changes(settings, root).await?,
    };
    let files = body
        .lines()
        .filter(|line| line.starts_with("diff --git ") || line.starts_with("diff -"))
        .count();
    let title = match files {
        0 => "Changes".to_owned(),
        1 => "Changes · 1 file".to_owned(),
        count => format!("Changes · {count} files"),
    };
    Ok(Changes { title, body })
}

/// Git options for plain output that keep the repository's file system monitor from starting.
/// External diff drivers and text conversions are turned off on the diff commands themselves.
const GIT_SAFETY: [&str; 6] = [
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.quotepath=off",
    "-c",
    "color.ui=never",
];

async fn git_changes(settings: &DiffSettings, root: &Path) -> Result<String> {
    let inside = git(root, &["rev-parse", "--is-inside-work-tree"], &[0, 128]).await?;
    if inside.trim() != "true" {
        bail!(
            "the workspace is not a Git repository. Set ui.diff.command to show changes another way"
        );
    }
    let has_commit = git(root, &["rev-parse", "--verify", "--quiet", "HEAD"], &[0, 1])
        .await?
        .trim()
        .len()
        >= 7;
    let diff = ["diff", "--no-ext-diff", "--no-textconv", "--no-color"];
    // Within the workspace folder, with paths relative to it, when it is inside a repository.
    let tracked = [&diff[..], &["--relative"]].concat();
    let mut body = if has_commit {
        git(root, &[&tracked[..], &["HEAD", "--"]].concat(), &[0]).await?
    } else {
        // Before the first commit, the staged files and the changes since they were staged.
        let staged = git(root, &[&tracked[..], &["--cached", "--"]].concat(), &[0]).await?;
        let unstaged = git(root, &[&tracked[..], &["--"]].concat(), &[0]).await?;
        staged + &unstaged
    };
    if settings.untracked {
        let listed = git(
            root,
            &["ls-files", "--others", "--exclude-standard", "-z"],
            &[0],
        )
        .await?;
        let files: Vec<_> = listed.split('\0').filter(|path| !path.is_empty()).collect();
        for path in files.iter().take(MAX_UNTRACKED) {
            if body.len() > settings.max_bytes {
                break;
            }
            // A file too large to show is named rather than read.
            let size = tokio::fs::symlink_metadata(root.join(path))
                .await
                .map_or(0, |metadata| metadata.len());
            if size > settings.max_bytes as u64 {
                body.push_str(&format!(
                    "\n[The untracked file {path} has {size} bytes and is not shown]\n"
                ));
                continue;
            }
            let added = [&diff[..], &["--no-index", "--", "/dev/null", path]].concat();
            body.push_str(&git(root, &added, &[0, 1]).await?);
        }
        if files.len() > MAX_UNTRACKED {
            body.push_str(&format!(
                "\n[{} more untracked files are not shown]\n",
                files.len() - MAX_UNTRACKED
            ));
        }
    }
    Ok(limited(body, settings.max_bytes))
}

async fn git(root: &Path, arguments: &[&str], accepted: &[i32]) -> Result<String> {
    run(
        root,
        "git",
        GIT_SAFETY.iter().copied().chain(arguments.iter().copied()),
        accepted,
    )
    .await
}

/// Runs a program in `root` and returns what it printed, when it exits with an accepted status.
async fn run<'a>(
    root: &Path,
    program: &str,
    arguments: impl Iterator<Item = &'a str>,
    accepted: &[i32],
) -> Result<String> {
    let output = Command::new(program)
        .args(arguments)
        .current_dir(root)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .with_context(|| format!("start {program:?}"))?;
    let status = output.status.code();
    ensure!(
        status.is_some_and(|code| accepted.contains(&code)),
        "{program} failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The diff, cut at a line when it is longer than `limit`, with a note of what was left out.
fn limited(mut body: String, limit: usize) -> String {
    if body.len() <= limit {
        return body;
    }
    let total = body.len();
    let end = body.floor_char_boundary(limit);
    let end = body[..end].rfind('\n').map_or(end, |line| line + 1);
    body.truncate(end);
    body.push_str(&format!(
        "\n[The diff continues. Only the first {end} of {total} bytes are shown.]\n"
    ));
    body
}

#[cfg(test)]
mod tests {
    use std::process::Command as Blocking;

    use super::*;

    fn git(root: &Path, arguments: &[&str]) {
        let status = Blocking::new("git")
            .args([
                "-c",
                "user.name=Alsvith",
                "-c",
                "user.email=alsvith@example.invalid",
            ])
            .args(arguments)
            .current_dir(root)
            .output()
            .unwrap()
            .status;
        assert!(status.success(), "git {arguments:?}");
    }

    #[tokio::test]
    async fn changes_cover_edits_new_files_and_a_repository_without_commits() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        let settings = DiffSettings::default();
        let error = collect(&settings, root).await.err().unwrap();
        assert!(
            format!("{error:#}").contains("not a Git repository"),
            "{error:#}"
        );

        git(root, &["init", "-q"]);
        std::fs::write(root.join("notes.md"), "first line\n").unwrap();
        git(root, &["add", "notes.md"]);
        let staged = collect(&settings, root).await.unwrap();
        assert_eq!(staged.title, "Changes · 1 file");
        assert!(staged.body.contains("+first line"), "{}", staged.body);

        git(root, &["commit", "-q", "-m", "Start"]);
        assert!(collect(&settings, root).await.unwrap().body.is_empty());
        std::fs::write(root.join("notes.md"), "first line\nsecond line\n").unwrap();
        std::fs::write(root.join("draft.md"), "A new draft.\n").unwrap();
        std::fs::write(root.join(".gitignore"), "ignored.md\n").unwrap();
        std::fs::write(root.join("ignored.md"), "Not shown.\n").unwrap();
        let changes = collect(&settings, root).await.unwrap();
        assert_eq!(changes.title, "Changes · 3 files", "{}", changes.body);
        for part in ["+second line", "+A new draft.", "b/draft.md", "+ignored.md"] {
            assert!(changes.body.contains(part), "{part}: {}", changes.body);
        }
        assert!(!changes.body.contains("Not shown."), "{}", changes.body);

        let tracked = DiffSettings {
            untracked: false,
            ..DiffSettings::default()
        };
        let changes = collect(&tracked, root).await.unwrap();
        assert_eq!(changes.title, "Changes · 1 file");
        assert!(!changes.body.contains("draft.md"));

        // A workspace in a subfolder sees only its own changes, and a large file is only named.
        let inner = root.join("inner");
        std::fs::create_dir(&inner).unwrap();
        std::fs::write(inner.join("large.log"), "x".repeat(8192)).unwrap();
        let small = DiffSettings {
            max_bytes: 4096,
            ..DiffSettings::default()
        };
        let changes = collect(&small, &inner).await.unwrap();
        assert_eq!(changes.title, "Changes", "{}", changes.body);
        assert_eq!(
            changes.body,
            "\n[The untracked file large.log has 8192 bytes and is not shown]\n"
        );
    }

    #[tokio::test]
    async fn a_configured_command_replaces_git() {
        let folder = tempfile::tempdir().unwrap();
        let settings = DiffSettings {
            command: Some(vec![
                "sh".into(),
                "-c".into(),
                "printf 'diff -u a b\\n-old\\n+new\\n'; exit 1".into(),
            ]),
            ..DiffSettings::default()
        };
        let changes = collect(&settings, folder.path()).await.unwrap();
        assert_eq!(changes.title, "Changes · 1 file");
        assert_eq!(changes.body, "diff -u a b\n-old\n+new\n");
        let failing = DiffSettings {
            command: Some(vec![
                "sh".into(),
                "-c".into(),
                "echo broken >&2; exit 2".into(),
            ]),
            ..DiffSettings::default()
        };
        let error = collect(&failing, folder.path()).await.err().unwrap();
        assert!(
            format!("{error:#}").contains("sh failed: broken"),
            "{error:#}"
        );
    }

    #[test]
    fn a_long_diff_ends_at_a_line_with_a_note() {
        let body = "+first\n+second\n+third\n".to_owned();
        assert_eq!(limited(body.clone(), 100), body);
        let cut = limited(body, 12);
        assert!(cut.starts_with("+first\n\n[The diff continues."), "{cut}");
        assert!(cut.contains("first 7 of 22 bytes"), "{cut}");
    }
}
