use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

use super::*;

fn ids(fixture: &Fixture) -> Vec<String> {
    let sessions: Value = serde_json::from_str(&successful(
        fixture
            .app()
            .args(["sessions", "list", "--all", "--json"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    let mut ids: Vec<String> = sessions
        .as_array()
        .unwrap()
        .iter()
        .map(|session| session["id"].as_str().unwrap().to_owned())
        .collect();
    ids.sort();
    ids
}

fn ask(fixture: &Fixture, prompt: &str) -> String {
    let output = fixture
        .app()
        .args(["run", "--json", prompt])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    events(&output.stdout)[0]["session_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn store(fixture: &Fixture, arguments: &[&str]) -> Output {
    fixture.app().arg("store").args(arguments).output().unwrap()
}

fn report(output: Output) -> Value {
    serde_json::from_str(&successful(output)).unwrap()
}

#[test]
fn a_backup_restores_deleted_sessions_and_the_replaced_store_stays_recoverable() {
    let (fixture, server) = Fixture::new(vec![
        chat_text("The library opens Tuesday."),
        chat_text("The pool opens Friday."),
        chat_text("At 9 a.m."),
    ]);
    fixture.config("openai_compatible");
    let library = ask(&fixture, "Find the library schedule");
    let backup = fixture.root.path().join("backup.sqlite3");
    let backup_path = backup.to_str().unwrap();

    let saved = report(store(&fixture, &["backup", backup_path, "--json"]));
    assert_eq!(saved["sessions"], 1);
    assert_eq!(saved["sha256"].as_str().unwrap().len(), 64);
    assert_eq!(saved["bytes"], fs::metadata(&backup).unwrap().len());
    assert_eq!(
        fs::metadata(&backup).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let again = store(&fixture, &["backup", backup_path]);
    assert!(!again.status.success());
    assert!(
        String::from_utf8_lossy(&again.stderr).contains("never overwrites"),
        "{}",
        String::from_utf8_lossy(&again.stderr)
    );
    assert_eq!(saved["bytes"], fs::metadata(&backup).unwrap().len());

    let pool = ask(&fixture, "Find the pool schedule");
    successful(
        fixture
            .app()
            .args(["sessions", "delete", &library, "--yes"])
            .output()
            .unwrap(),
    );
    assert_eq!(ids(&fixture), std::slice::from_ref(&pool));

    let preview = successful(store(&fixture, &["restore", backup_path]));
    assert!(preview.contains("Contents: 1 session"), "{preview}");
    assert!(preview.contains("Integrity: ok"), "{preview}");
    assert!(preview.contains("Pass --yes"), "{preview}");
    assert_eq!(
        ids(&fixture),
        std::slice::from_ref(&pool),
        "a preview changes nothing"
    );

    let restored = report(store(
        &fixture,
        &["restore", backup_path, "--yes", "--json"],
    ));
    assert_eq!(restored["sessions"], 1);
    assert_eq!(restored["previous_sessions"], 1);
    assert_eq!(ids(&fixture), std::slice::from_ref(&library));
    let hits: Value = serde_json::from_str(&successful(
        fixture
            .app()
            .args(["sessions", "search", "--json", "library"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(hits[0]["session_id"], library.as_str());
    assert!(
        successful(
            fixture
                .app()
                .args(["run", "--resume", &library, "What time?"])
                .output()
                .unwrap()
        )
        .contains("At 9 a.m.")
    );
    let requests = server.join().unwrap();
    assert!(
        requests[2].body["messages"]
            .to_string()
            .contains("The library opens Tuesday."),
        "the restored conversation kept its history"
    );
    let health = report(store(&fixture, &["check", "--json"]));
    assert_eq!(health["problems"], json!([]));
    assert_eq!(health["sessions"], 1);

    let previous = restored["previous"].as_str().unwrap();
    assert_eq!(
        fs::metadata(previous).unwrap().permissions().mode() & 0o777,
        0o600
    );
    report(store(&fixture, &["restore", previous, "--yes", "--json"]));
    assert_eq!(
        ids(&fixture),
        [pool],
        "the replaced store can be brought back"
    );
}

#[test]
fn damaged_files_are_reported_and_never_restored() {
    let (fixture, server) = Fixture::new(vec![chat_text("The library opens Tuesday.")]);
    fixture.config("openai_compatible");
    let library = ask(&fixture, "Find the library schedule");
    server.join().unwrap();
    let good = fixture.root.path().join("good.sqlite3");
    report(store(
        &fixture,
        &["backup", good.to_str().unwrap(), "--json"],
    ));

    let damaged = fixture.root.path().join("damaged.sqlite3");
    let mut bytes = fs::read(&good).unwrap();
    bytes[4096..40_960].fill(0xa5);
    fs::write(&damaged, &bytes).unwrap();
    let notes = fixture.root.path().join("notes.txt");
    fs::write(&notes, "These are meeting notes, not a database.\n").unwrap();

    for file in [&damaged, &notes] {
        let file = file.to_str().unwrap();
        let preview = store(&fixture, &["restore", file]);
        assert_eq!(preview.status.code(), Some(1), "{preview:?}");
        let text = String::from_utf8_lossy(&preview.stdout);
        assert!(text.contains("problems"), "{text}");
        assert!(!text.contains("Pass --yes"), "{text}");

        let refused = store(&fixture, &["restore", file, "--yes"]);
        assert_eq!(refused.status.code(), Some(2));
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains("failed verification"),
            "{}",
            String::from_utf8_lossy(&refused.stderr)
        );
    }
    let data = fixture.root.path().join("data");
    assert!(
        fs::read_dir(&data).unwrap().all(|entry| !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("sessions.before-restore-")),
        "a refused restore saves nothing"
    );
    assert_eq!(ids(&fixture), [library]);

    let live = fixture.root.path().join("live.sqlite3");
    fs::write(&live, fs::read(&good).unwrap()).unwrap();
    fs::write(live.with_file_name("live.sqlite3-wal"), b"pending pages").unwrap();
    let copied = store(&fixture, &["restore", live.to_str().unwrap(), "--yes"]);
    assert!(
        String::from_utf8_lossy(&copied.stderr).contains("unmerged write-ahead log"),
        "{}",
        String::from_utf8_lossy(&copied.stderr)
    );

    for suffix in ["", "-wal", "-shm"] {
        let _ = fs::remove_file(data.join(format!("sessions.sqlite3{suffix}")));
    }
    fs::write(data.join("sessions.sqlite3"), &bytes).unwrap();
    fs::set_permissions(
        data.join("sessions.sqlite3"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let check = store(&fixture, &["check"]);
    assert_eq!(check.status.code(), Some(1), "{check:?}");
    assert!(String::from_utf8_lossy(&check.stdout).contains("Integrity: "));
    let quick: Value =
        serde_json::from_slice(&store(&fixture, &["check", "--quick", "--json"]).stdout).unwrap();
    assert!(!quick["problems"].as_array().unwrap().is_empty());
}

#[test]
fn a_restore_waits_for_running_sessions_and_supervisors() {
    let (fixture, server) = Fixture::new(vec![chat_text("The library opens Tuesday.")]);
    fixture.config("openai_compatible");
    let library = ask(&fixture, "Find the library schedule");
    server.join().unwrap();
    let backup = fixture.root.path().join("backup.sqlite3");
    report(store(
        &fixture,
        &["backup", backup.to_str().unwrap(), "--json"],
    ));
    let restore = || store(&fixture, &["restore", backup.to_str().unwrap(), "--yes"]);
    let data = fixture.root.path().join("data");

    let lease = fs::File::open(data.join("locks").join(&library)).unwrap();
    lease.lock().unwrap();
    let busy = restore();
    assert_eq!(busy.status.code(), Some(2));
    let message = String::from_utf8_lossy(&busy.stderr).into_owned();
    assert!(
        message.contains(&library) && message.contains("is active"),
        "{message}"
    );
    lease.unlock().unwrap();

    let supervisor = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(data.join("queue-supervisor.lock"))
        .unwrap();
    supervisor.lock().unwrap();
    let supervised = restore();
    assert!(
        String::from_utf8_lossy(&supervised.stderr).contains("queue supervisor is already active"),
        "{}",
        String::from_utf8_lossy(&supervised.stderr)
    );
    supervisor.unlock().unwrap();

    successful(restore());
    assert_eq!(ids(&fixture), [library]);
}
