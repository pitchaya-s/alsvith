use super::*;
use std::os::unix::fs::PermissionsExt;

pub(super) fn git(root: &Path, args: &[&str]) -> String {
    successful(
        Command::new("git")
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .current_dir(root)
            .args(args)
            .output()
            .unwrap(),
    )
}

fn initialize(root: &Path) {
    git(root, &["init", "--quiet", "--initial-branch=main"]);
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/note.md"), "Committed note.\n").unwrap();
    fs::write(root.join("src/link.txt"), "Committed text.\n").unwrap();
    fs::write(root.join(".gitignore"), "ignored.local\n").unwrap();
    fs::write(
        root.join(".gitattributes"),
        "*.md filter=fixture\n*.txt filter=linked\n",
    )
    .unwrap();
    git(root, &["add", "."]);
    git(
        root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "Fixture",
        ],
    );
}

#[test]
fn named_worktrees_isolate_turns_and_preserve_the_branch_on_cleanup() {
    let (fixture, server) = Fixture::new(vec![
        chat_call(
            "files_replace",
            json!({"path":"src/note.md", "old":"Committed note.", "new":"Worktree note."}),
            true,
        ),
        chat_call("git_inspect", json!({}), true),
        chat_text("The worktree note is updated."),
        chat_text("Resumed in the same checkout."),
    ]);
    fixture.config("openai_compatible");
    let source = fixture.workspace().join("source project");
    fs::create_dir(&source).unwrap();
    initialize(&source);
    let hooks = source.join(".git/fixture-hooks");
    fs::create_dir(&hooks).unwrap();
    let hook = hooks.join("post-checkout");
    fs::write(&hook, "#!/bin/sh\n: > hook-ran\n").unwrap();
    fs::set_permissions(hook, fs::Permissions::from_mode(0o700)).unwrap();
    git(
        &source,
        &["config", "core.hooksPath", hooks.to_str().unwrap()],
    );
    git(&source, &["config", "filter.fixture.smudge", "false"]);
    git(&source, &["config", "filter.fixture.required", "true"]);
    let linked_config = source.join(".git/linked-config");
    fs::write(
        &linked_config,
        "[filter \"linked\"]\n\tsmudge = false\n\trequired = true\n",
    )
    .unwrap();
    git(
        &source,
        &[
            "config",
            &format!("includeIf.gitdir:{}/.git/worktrees/.path", source.display()),
            linked_config.to_str().unwrap(),
        ],
    );
    fs::write(source.join("src/note.md"), "Original checkout has edits.\n").unwrap();
    fs::write(source.join("ignored.local"), "Untracked setup\n").unwrap();

    let command = || {
        let mut command = fixture.app();
        command.arg("--workspace").arg(&source);
        command
    };
    let created: Value = serde_json::from_str(&successful(
        command()
            .args(["worktrees", "create", "notes", "--base", "HEAD", "--json"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    let path = PathBuf::from(created["path"].as_str().unwrap());
    assert_eq!(created["branch"], "alsvith/notes");
    assert_eq!(
        fs::read_to_string(path.join("src/note.md")).unwrap(),
        "Committed note.\n"
    );
    assert_eq!(
        fs::read_to_string(path.join("src/link.txt")).unwrap(),
        "Committed text.\n"
    );
    assert!(!path.join("hook-ran").exists() && !path.join("ignored.local").exists());

    let output = successful(
        command()
            .args([
                "--worktree",
                "notes",
                "--policy",
                "approve-for-me",
                "run",
                "--json",
                "Update the worktree note.",
            ])
            .output()
            .unwrap(),
    );
    let journal = events(output.as_bytes());
    let session = journal[0]["session_id"].as_str().unwrap();
    let inspection = &journal
        .iter()
        .find(|event| event["event"] == "tool_finished" && event["result"]["name"] == "git_inspect")
        .unwrap()["result"];
    assert_eq!(inspection["status"], "completed");
    assert_eq!(
        inspection["content"],
        "HEAD points to refs/heads/alsvith/notes"
    );
    assert_eq!(
        fs::read_to_string(path.join("src/note.md")).unwrap(),
        "Worktree note.\n"
    );
    assert_eq!(
        fs::read_to_string(source.join("src/note.md")).unwrap(),
        "Original checkout has edits.\n"
    );
    assert_eq!(git(&source, &["branch", "--show-current"]).trim(), "main");
    let resumed = successful(
        command()
            .args([
                "--worktree",
                "notes",
                "run",
                "--resume",
                session,
                "Continue.",
            ])
            .output()
            .unwrap(),
    );
    assert!(resumed.contains("Resumed in the same checkout."));
    assert_eq!(server.join().unwrap().len(), 4);

    let dirty = command()
        .args(["worktrees", "remove", "notes"])
        .output()
        .unwrap();
    assert!(!dirty.status.success());
    assert!(String::from_utf8_lossy(&dirty.stderr).contains("contains changes"));
    fs::write(path.join("src/note.md"), "Committed note.\n").unwrap();
    fs::write(path.join("ignored.local"), "keep this local file\n").unwrap();
    let ignored = command()
        .args(["worktrees", "remove", "notes"])
        .output()
        .unwrap();
    assert!(!ignored.status.success() && path.join("ignored.local").exists());
    fs::remove_file(path.join("ignored.local")).unwrap();
    successful(
        command()
            .args(["worktrees", "remove", "notes"])
            .output()
            .unwrap(),
    );
    assert!(!path.exists());
    assert_eq!(
        git(&source, &["rev-parse", "alsvith/notes"]).trim(),
        created["head"].as_str().unwrap()
    );
    let pending = path.parent().unwrap().join(".notes.pending");
    fs::write(&pending, "").unwrap();
    fs::set_permissions(&pending, fs::Permissions::from_mode(0o600)).unwrap();
    git(
        &source,
        &[
            "worktree",
            "add",
            "--quiet",
            "--no-checkout",
            "--",
            path.to_str().unwrap(),
            "alsvith/notes",
        ],
    );
    fs::create_dir(path.join("src")).unwrap();
    let overlap = path.join("src/note.md");
    fs::write(&overlap, "Local recovery work.\n").unwrap();
    let retry = command()
        .args(["worktrees", "create", "notes"])
        .output()
        .unwrap();
    assert!(!retry.status.success());
    assert!(String::from_utf8_lossy(&retry.stderr).contains("would be overwritten"));
    assert_eq!(
        fs::read_to_string(&overlap).unwrap(),
        "Local recovery work.\n"
    );
    fs::remove_file(overlap).unwrap();
    let reopened: Value = serde_json::from_str(&successful(
        command()
            .args(["worktrees", "create", "notes", "--json"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(reopened, created);
    assert!(!pending.exists());
}

#[test]
fn a_named_worktree_keeps_the_selected_subdirectory_scope() {
    let (fixture, server) = Fixture::new(vec![
        chat_call("files_read", json!({"path":"note.md"}), true),
        chat_text("The scoped note is available."),
    ]);
    fixture.config("openai_compatible");
    let root = fixture.workspace();
    initialize(&root);
    let output = successful(
        fixture
            .app()
            .arg("--workspace")
            .arg(root.join("src"))
            .args(["--worktree", "scoped", "run", "--json", "Read note.md."])
            .output()
            .unwrap(),
    );
    let journal = events(output.as_bytes());
    let read = &journal
        .iter()
        .find(|event| event["event"] == "tool_finished")
        .unwrap()["result"];
    assert_eq!(read["status"], "completed");
    assert!(
        read["content"]
            .as_str()
            .unwrap()
            .contains("Committed note.")
    );
    server.join().unwrap();

    let uncommitted = root.join("uncommitted");
    fs::create_dir(&uncommitted).unwrap();
    let missing = fixture
        .app()
        .arg("--workspace")
        .arg(uncommitted)
        .args(["worktrees", "create", "not-created"])
        .output()
        .unwrap();
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("must exist in the starting commit"));
    assert!(git(&root, &["branch", "--list", "alsvith/not-created"]).is_empty());
}
