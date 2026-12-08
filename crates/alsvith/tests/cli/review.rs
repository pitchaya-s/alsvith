use std::process::{Child, Stdio};

use uuid::Uuid;

use super::*;

fn edit_call() -> String {
    chat_call(
        "files_replace",
        json!({"path":"reviewed.md","old":"before","new":"after"}),
        true,
    )
}

fn start_review(fixture: &Fixture, workspace: &Path, request: &str) -> Child {
    fixture
        .app()
        .arg("--workspace")
        .arg(workspace)
        .args([
            "run",
            "--wait-for-review",
            "--json",
            "--request-id",
            request,
            "Review the proposed edit.",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn wait_for_review(fixture: &Fixture, session: &str) -> Value {
    let until = Instant::now() + Duration::from_secs(8);
    loop {
        let result = fixture
            .app()
            .args(["review", "list", session, "--json"])
            .output()
            .unwrap();
        if result.status.success() {
            let reviews: Vec<Value> = serde_json::from_slice(&result.stdout).unwrap();
            if let Some(review) = reviews.into_iter().next() {
                return review;
            }
        }
        assert!(Instant::now() < until, "no waiting review appeared");
        thread::sleep(Duration::from_millis(30));
    }
}

#[test]
fn an_independent_client_approves_only_the_current_journaled_plan() {
    let (fixture, server) = Fixture::new(vec![
        edit_call(),
        chat_text("Reviewed edit settled."),
        edit_call(),
        chat_text("The file changed while waiting."),
    ]);
    fixture.config("openai_compatible");
    let workspace = fixture.workspace();
    let file = workspace.join("reviewed.md");
    fs::write(&file, "before\n").unwrap();

    for modified_while_waiting in [false, true] {
        let request = Uuid::new_v4().to_string();
        let owner = start_review(&fixture, &workspace, &request);
        let offer = wait_for_review(&fixture, &request);
        let review = offer["review"]["id"].as_str().unwrap();
        assert_eq!(offer["session_id"], request);
        assert_eq!(offer["run_id"], request);
        assert_eq!(offer["request_id"], request);
        assert!(offer["sequence"].as_i64().unwrap() > 0);
        assert!(offer["approved"].is_null());
        assert_eq!(offer["review"]["tool"], "files_replace");
        assert!(
            offer["review"]["plan"]["preview"]
                .as_str()
                .unwrap()
                .contains("-before\n+after")
        );
        let show = successful(
            fixture
                .app()
                .args(["review", "show", review, "--json"])
                .output()
                .unwrap(),
        );
        assert_eq!(serde_json::from_str::<Value>(&show).unwrap(), offer);
        assert_eq!(fs::read_to_string(&file).unwrap(), "before\n");
        assert_eq!(
            fixture
                .app()
                .args(["review", "approve", &Uuid::new_v4().to_string()])
                .output()
                .unwrap()
                .status
                .code(),
            Some(2),
        );
        if modified_while_waiting {
            fs::write(&file, "concurrent edit\n").unwrap();
        }
        successful(
            fixture
                .app()
                .args(["review", "approve", review])
                .output()
                .unwrap(),
        );
        let output = successful(owner.wait_with_output().unwrap());
        let projected = events(output.as_bytes());
        assert!(projected.iter().any(|event| {
            event["event"] == "approval_resolved"
                && event["approved"] == true
                && event["id"] == review
        }));
        let finished = projected
            .iter()
            .find(|event| event["event"] == "tool_finished")
            .unwrap();
        if modified_while_waiting {
            assert_eq!(finished["result"]["status"], "failed");
            assert_eq!(fs::read_to_string(&file).unwrap(), "concurrent edit\n");
        } else {
            assert_eq!(finished["result"]["status"], "completed");
            assert_eq!(fs::read_to_string(&file).unwrap(), "after\n");
        }
        let repeated = fixture
            .app()
            .args(["review", "approve", review])
            .output()
            .unwrap();
        assert_eq!(repeated.status.code(), Some(2));
        fs::write(&file, "before\n").unwrap();
    }
    assert_eq!(server.join().unwrap().len(), 4);
}

#[test]
fn a_waiting_review_cannot_survive_the_executing_process() {
    let (fixture, server) = Fixture::new(vec![edit_call()]);
    fixture.config("openai_compatible");
    let workspace = fixture.workspace();
    let target = workspace.join("reviewed.md");
    fs::write(&target, "before\n").unwrap();
    let request = Uuid::new_v4().to_string();
    let mut owner = start_review(&fixture, &workspace, &request);
    let offer = wait_for_review(&fixture, &request);
    let review = offer["review"]["id"].as_str().unwrap();
    owner.kill().unwrap();
    owner.wait().unwrap();
    let rejected = fixture
        .app()
        .args(["review", "approve", review])
        .output()
        .unwrap();
    assert_eq!(rejected.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("execution owner"));
    assert_eq!(
        successful(
            fixture
                .app()
                .args(["review", "list", &request, "--json"])
                .output()
                .unwrap()
        )
        .trim(),
        "[]",
    );
    let snapshot = successful(
        fixture
            .app()
            .args(["sessions", "export", &request])
            .output()
            .unwrap(),
    );
    assert_eq!(
        events(snapshot.as_bytes()).last().unwrap()["event"],
        "approval_required"
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), "before\n");
    assert_eq!(server.join().unwrap().len(), 1);
}

#[test]
fn a_local_decline_reaches_the_model_without_dispatching_an_effect() {
    let (fixture, server) = Fixture::new(vec![edit_call(), chat_text("The edit was declined.")]);
    fixture.config("openai_compatible");
    let workspace = fixture.workspace();
    let target = workspace.join("reviewed.md");
    fs::write(&target, "before\n").unwrap();
    let request = Uuid::new_v4().to_string();
    let owner = start_review(&fixture, &workspace, &request);
    let offer = wait_for_review(&fixture, &request);
    let id = offer["review"]["id"].as_str().unwrap();
    successful(
        fixture
            .app()
            .args(["review", "decline", id])
            .output()
            .unwrap(),
    );
    let output = successful(owner.wait_with_output().unwrap());
    let journal = events(output.as_bytes());
    assert!(journal.iter().any(|event| {
        event["event"] == "approval_resolved" && event["approved"] == false && event["id"] == id
    }));
    assert!(!journal.iter().any(|event| event["event"] == "tool_started"));
    assert_eq!(fs::read_to_string(&target).unwrap(), "before\n");
    let call = &server.join().unwrap()[1];
    assert!(
        call.body["messages"]
            .to_string()
            .contains("user declined this action")
    );
}
