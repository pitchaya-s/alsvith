use std::{process::Stdio, sync::mpsc};

use uuid::Uuid;

use super::*;

fn json_command(fixture: &Fixture, args: &[&str]) -> Value {
    serde_json::from_str(&successful(fixture.app().args(args).output().unwrap())).unwrap()
}

#[test]
fn repeated_request_returns_its_receipt_without_repeating_inference() {
    let (fixture, server) = Fixture::new(vec![chat_text("Draft completed.")]);
    fixture.config("openai_compatible");
    let request = Uuid::new_v4().to_string();
    let args = ["run", "--json", "--request-id", &request, "Draft this"];
    let output = successful(fixture.app().args(args).output().unwrap());
    let logged = events(output.as_bytes());
    assert_eq!(logged[0]["session_id"], request);
    assert_eq!(logged[0]["run_id"], request);
    let receipt = json_command(&fixture, &args);
    assert_eq!(receipt["status"], "completed");
    assert_eq!(receipt["request_id"], request);
    assert_eq!(receipt["first_sequence"], 1);
    assert_eq!(receipt["last_sequence"], logged.last().unwrap()["sequence"]);
    let reused = fixture
        .app()
        .args([
            "run",
            "--json",
            "--request-id",
            &request,
            "Different prompt",
        ])
        .output()
        .unwrap();
    assert_eq!(reused.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&reused.stderr).contains("different profile or input"));
    assert_eq!(server.join().unwrap().len(), 1);
}

#[test]
fn a_second_process_cancels_inference_without_replaying_the_request() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let fixture = Fixture {
        root: tempdir().unwrap(),
        endpoint: format!("http://{}/v1", listener.local_addr().unwrap()),
    };
    fixture.config("openai_compatible");
    let (observed, requested) = mpsc::sync_channel(0);
    let (release, hold) = mpsc::sync_channel(0);
    let server = thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        observed.send(read_request(&socket)).unwrap();
        hold.recv_timeout(Duration::from_secs(12)).unwrap();
        listener.set_nonblocking(true).unwrap();
        assert!(matches!(
            listener.accept(),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
        ));
    });
    let request = Uuid::new_v4().to_string();
    let args = [
        "run",
        "--json",
        "--request-id",
        &request,
        "Wait for a long answer.",
    ];
    let owner = fixture
        .app()
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    requested.recv_timeout(Duration::from_secs(8)).unwrap();
    let signaled = json_command(&fixture, &["queue", "cancel", &request, "--json"]);
    assert_eq!(signaled["status"], "running");
    assert_eq!(signaled["cancel_requested"], true);
    let output = owner.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(130));
    assert_eq!(
        events(&output.stdout).last().unwrap()["outcome"],
        "cancelled"
    );
    let receipt = json_command(&fixture, &["queue", "show", &request, "--json"]);
    assert_eq!(receipt["status"], "cancelled");
    assert_eq!(receipt["cancel_requested"], true);
    let retry = fixture.app().args(args).output().unwrap();
    assert_eq!(retry.status.code(), Some(130));
    assert_eq!(events(&retry.stdout)[0], receipt);
    release.send(()).unwrap();
    server.join().unwrap();
}

#[test]
fn requests_are_executed_in_order_across_processes_and_can_be_withdrawn() {
    let (fixture, server) =
        Fixture::new(vec![chat_text("First result"), chat_text("Second result")]);
    fixture.config("openai_compatible");
    let first = Uuid::new_v4().to_string();
    let cancelled = Uuid::new_v4().to_string();
    let next = Uuid::new_v4().to_string();
    let initial = json_command(
        &fixture,
        &[
            "run",
            "--json",
            "--enqueue",
            "--request-id",
            &first,
            "First queued request",
        ],
    );
    assert_eq!(initial["status"], "queued");
    let withdrawal = json_command(
        &fixture,
        &[
            "run",
            "--enqueue",
            "--json",
            "--resume",
            &first,
            "--request-id",
            &cancelled,
            "Withdraw this",
        ],
    );
    assert_eq!(withdrawal["status"], "queued");
    let waiting = fixture
        .app()
        .args([
            "run",
            "--json",
            "--resume",
            &first,
            "--request-id",
            &next,
            "Second queued request",
        ])
        .output()
        .unwrap();
    assert_eq!(waiting.status.code(), Some(5));
    let third = &events(&waiting.stdout)[0];
    assert_eq!(third["status"], "queued");
    assert_eq!(
        json_command(&fixture, &["queue", "cancel", &cancelled, "--json"])["status"],
        "cancelled"
    );
    for id in [&first, &next] {
        let result = successful(
            fixture
                .app()
                .args(["queue", "run", &first, "--json"])
                .output()
                .unwrap(),
        );
        let projection = events(result.as_bytes());
        assert_eq!(projection[0]["run_id"], *id);
        assert_eq!(projection.last().unwrap()["outcome"], "completed");
    }
    let receipts = json_command(&fixture, &["queue", "list", &first, "--json"]);
    assert_eq!(receipts.as_array().unwrap().len(), 3);
    let requests = server.join().unwrap();
    assert_eq!(
        requests[0].body["messages"][1]["content"],
        "First queued request"
    );
    let history = &requests[1].body["messages"].as_array().unwrap();
    assert_eq!(history.last().unwrap()["content"], "Second queued request");
    assert!(!requests[1].body.to_string().contains("Withdraw this"));
}

#[test]
fn killed_owner_leaves_followup_queued_and_the_started_request_is_never_replayed() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let fixture = Fixture {
        root: tempdir().unwrap(),
        endpoint: format!("http://{}/v1", listener.local_addr().unwrap()),
    };
    fixture.config("openai_compatible");

    let (received, first_request) = mpsc::sync_channel(0);
    let (resume_server, resume) = mpsc::sync_channel(0);
    let server = thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let first = read_request(&socket);
        received.send(first).unwrap();
        resume.recv_timeout(Duration::from_secs(12)).unwrap();
        drop(socket);
        serve(
            listener,
            vec![("text/event-stream", chat_text("Recovered follow-up"))],
        )
    });

    let start = Uuid::new_v4().to_string();
    let pending = Uuid::new_v4().to_string();
    let mut process = fixture
        .app()
        .args(["run", "--json", "--request-id", &start, "Started request"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let request = first_request.recv_timeout(Duration::from_secs(8)).unwrap();
    assert_eq!(request.body["messages"][1]["content"], "Started request");
    assert_eq!(
        json_command(&fixture, &["queue", "show", &start, "--json"])["status"],
        "running"
    );
    let followup = json_command(
        &fixture,
        &[
            "run",
            "--resume",
            &start,
            "--request-id",
            &pending,
            "--enqueue",
            "--json",
            "Follow-up after recovery",
        ],
    );
    assert_eq!(followup["status"], "queued");
    process.kill().unwrap();
    process.wait().unwrap();
    resume_server.send(()).unwrap();

    let lost = json_command(&fixture, &["queue", "show", &start, "--json"]);
    assert_eq!(lost["status"], "interrupted");
    assert_eq!(lost["first_sequence"], 1);
    assert!(lost["last_sequence"].as_i64().unwrap() >= 2);
    let repeated = fixture
        .app()
        .args(["run", "--json", "--request-id", &start, "Started request"])
        .output()
        .unwrap();
    assert_eq!(repeated.status.code(), Some(4));
    assert_eq!(events(&repeated.stdout)[0]["status"], "interrupted");
    let result = successful(
        fixture
            .app()
            .args(["queue", "run", &start, "--json"])
            .output()
            .unwrap(),
    );
    assert_eq!(events(result.as_bytes())[0]["run_id"], pending);
    let request = server.join().unwrap().remove(0);
    assert_eq!(
        request.body["messages"].as_array().unwrap().last().unwrap()["content"],
        "Follow-up after recovery"
    );
}
