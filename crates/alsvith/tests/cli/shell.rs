use super::*;

#[test]
fn completion_scripts_and_manual_pages_cover_every_command_without_local_state() {
    let (fixture, server) = Fixture::new(Vec::new());
    server.join().unwrap();
    let run = |arguments: &[&str]| successful(fixture.app().args(arguments).output().unwrap());

    for (shell, marker) in [
        ("bash", "complete -F _alsvth"),
        ("zsh", "#compdef alsvth"),
        ("fish", "complete -c alsvth"),
        ("elvish", "edit:completion:arg-completer[alsvth]"),
        (
            "powershell",
            "Register-ArgumentCompleter -Native -CommandName 'alsvth'",
        ),
    ] {
        let script = run(&["completions", shell]);
        assert!(script.contains(marker), "{shell} script has no {marker:?}");
        for word in ["sessions", "store", "restore", "data-dir"] {
            assert!(script.contains(word), "{shell} script omits {word}");
        }
    }
    let unknown = fixture
        .app()
        .args(["completions", "tcsh"])
        .output()
        .unwrap();
    assert_eq!(unknown.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("possible values: bash"));

    let page = run(&["man"]);
    assert!(page.contains(".TH alsvth 1"), "{page}");
    assert!(page.contains("alsvth\\-store(1)"), "{page}");
    assert!(!page.contains("alsvth\\-help(1)"), "{page}");

    let pages = fixture.root.path().join("share/man/man1");
    let summary = run(&["man", "--dir", pages.to_str().unwrap()]);
    let written = fs::read_dir(&pages).unwrap().count();
    assert!(
        summary.starts_with(&format!("Wrote {written} manual pages to ")),
        "{summary}"
    );
    for name in [
        "alsvth.1",
        "alsvth-run.1",
        "alsvth-sessions-export.1",
        "alsvth-store-restore.1",
        "alsvth-completions.1",
    ] {
        let page = fs::read_to_string(pages.join(name)).unwrap();
        assert!(page.contains(".SH SYNOPSIS"), "{name}");
    }
    assert!(!pages.join("alsvth-help.1").exists());
    let restore = fs::read_to_string(pages.join("alsvth-store-restore.1")).unwrap();
    assert!(restore.contains("\\fB\\-\\-yes\\fR"), "{restore}");

    assert!(!fixture.root.path().join("config.lua").exists());
    assert!(
        !fixture.root.path().join("data").exists(),
        "generating scripts and pages opens no session store"
    );
}

#[cfg(unix)]
#[test]
fn the_bash_script_completes_commands_options_and_values() {
    if Command::new("bash").arg("--version").output().is_err() {
        return;
    }
    let (fixture, server) = Fixture::new(Vec::new());
    server.join().unwrap();
    let script = fixture.root.path().join("alsvth.bash");
    fs::write(
        &script,
        successful(
            fixture
                .app()
                .args(["completions", "bash"])
                .output()
                .unwrap(),
        ),
    )
    .unwrap();
    let complete = |line: &[&str]| {
        let output = Command::new("bash")
            .args(["--noprofile", "--norc", "-c"])
            .arg(
                r#"source "$1" || exit 1; shift
                   COMP_WORDS=("$@"); COMP_CWORD=$(($# - 1))
                   _alsvth alsvth "${COMP_WORDS[COMP_CWORD]}" "${COMP_WORDS[COMP_CWORD - 1]}"
                   printf '%s\n' "${COMPREPLY[@]}""#,
            )
            .arg("bash")
            .arg(&script)
            .args(line)
            .output()
            .unwrap();
        successful(output)
            .lines()
            .map(str::to_owned)
            .collect::<Vec<String>>()
    };
    assert_eq!(complete(&["alsvth", "sto"]), ["store"]);
    assert_eq!(complete(&["alsvth", "store", "re"]), ["restore"]);
    assert_eq!(complete(&["alsvth", "store", "check", "--q"]), ["--quick"]);
    assert_eq!(complete(&["alsvth", "completions", "z"]), ["zsh"]);
    let sessions = complete(&["alsvth", "sessions", ""]);
    for command in ["list", "export", "search", "delete"] {
        assert!(sessions.iter().any(|word| word == command), "{sessions:?}");
    }
}

#[test]
fn the_version_names_the_release_and_target_and_doctor_repeats_it() {
    let (fixture, server) = Fixture::new(Vec::new());
    server.join().unwrap();
    let version = successful(fixture.app().arg("--version").output().unwrap());
    let expected = format!("alsvth {} (", env!("CARGO_PKG_VERSION"));
    assert!(version.starts_with(&expected), "{version}");
    assert!(version.trim_end().ends_with(')'), "{version}");
    assert_eq!(version.lines().count(), 1);
    let doctor = successful(fixture.app().arg("doctor").output().unwrap());
    assert_eq!(
        doctor.lines().next().unwrap(),
        version.trim_end().replacen("alsvth ", "Version: ", 1)
    );
}

#[test]
fn reopening_options_apply_only_to_the_terminal_interface() {
    let (fixture, server) = Fixture::new(Vec::new());
    server.join().unwrap();
    let refused = |arguments: &[&str]| {
        let output = fixture.app().args(arguments).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{arguments:?}");
        String::from_utf8_lossy(&output.stderr).into_owned()
    };
    for arguments in [
        &["--continue", "doctor"][..],
        &["-c", "sessions", "list"],
        &[
            "--resume",
            "00000000-0000-4000-8000-000000000000",
            "run",
            "Hello.",
        ],
    ] {
        let message = refused(arguments);
        assert!(message.contains("alsvth run --resume SESSION"), "{message}");
    }
    let both = refused(&["--continue", "--resume"]);
    assert!(both.contains("cannot be used with"), "{both}");
    let piped = refused(&["--continue"]);
    assert!(piped.contains("use `alsvth run` when piping"), "{piped}");
}

#[cfg(unix)]
#[test]
fn a_reader_that_closes_the_pipe_ends_the_command_without_a_crash_report() {
    use std::{os::unix::process::ExitStatusExt, process::Stdio};

    let (fixture, server) = Fixture::new(Vec::new());
    server.join().unwrap();
    let mut child = fixture
        .app()
        .arg("doctor")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Close the read end before the command prints its first line.
    drop(child.stdout.take());
    let output = child.wait_with_output().unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(!errors.contains("panicked"), "{errors}");
    assert!(!errors.contains("internal error"), "{errors}");
    assert!(
        output.status.code() == Some(141) || output.status.signal() == Some(13),
        "{:?}",
        output.status
    );
}
