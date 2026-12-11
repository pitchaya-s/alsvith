//! `run --continue` picks up the most recent conversation.

use std::fs;

use super::{Fixture, chat_text, events, successful};

#[test]
fn run_continue_sends_the_prompt_to_the_latest_conversation_of_the_workspace() {
    let (fixture, server) = Fixture::new(vec![
        chat_text("Noted the launch date."),
        chat_text("Noted the other project."),
        chat_text("The launch is on Friday."),
    ]);
    fixture.config("openai_compatible");
    let workspace = fixture.workspace();
    let other = fixture.root.path().join("other");
    fs::create_dir_all(&other).unwrap();
    let run = |folder: &std::path::Path, arguments: &[&str]| {
        let mut command = fixture.app();
        command
            .arg("--workspace")
            .arg(folder)
            .args(["run", "--json"]);
        command.args(arguments);
        events(successful(command.output().unwrap()).as_bytes())
    };

    let first = run(&workspace, &["The launch is on Friday."]);
    let session = first[0]["session_id"].as_str().unwrap().to_owned();
    // A newer conversation in another workspace is not the one to continue here.
    run(&other, &["Another project starts in May."]);
    let continued = run(&workspace, &["--continue", "When is the launch?"]);
    assert_eq!(continued[0]["session_id"], session.as_str());

    let output = fixture
        .app()
        .args(["--no-workspace", "run", "--continue", "Anything earlier?"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("there is no earlier conversation to continue"),
        "{stderr}"
    );

    let output = fixture
        .app()
        .args(["run", "--continue", "--resume", &session, "Both?"])
        .output()
        .unwrap();
    assert!(!output.status.success());

    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 3);
    let history = requests[2].body["messages"].to_string();
    assert!(history.contains("The launch is on Friday."), "{history}");
    assert!(!history.contains("Another project"), "{history}");
}
