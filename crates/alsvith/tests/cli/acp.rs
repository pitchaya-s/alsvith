use super::*;
use std::{
    process::{Child, ChildStdin, Stdio},
    sync::mpsc::{self, Receiver},
};

struct Editor {
    child: Child,
    input: Option<ChildStdin>,
    output: Receiver<Value>,
}

const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/nxQAAAAASUVORK5CYII=";

impl Editor {
    fn start(fixture: &Fixture) -> Self {
        let mut child = fixture
            .app()
            .args(["--policy", "ask-for-approval", "acp"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let (sender, output) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let line = line.unwrap();
                let message =
                    serde_json::from_str(&line).expect("stdout must contain only ACP messages");
                if sender.send(message).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            input,
            output,
        }
    }

    fn send(&mut self, message: Value) {
        let input = self.input.as_mut().unwrap();
        writeln!(input, "{message}").unwrap();
        input.flush().unwrap();
    }

    fn request(&mut self, id: u64, method: &str, params: Value) {
        self.send(json!({"jsonrpc":"2.0", "id":id, "method":method, "params":params}));
    }

    fn wait_for(&self, matched: impl Fn(&Value) -> bool) -> (Value, Vec<Value>) {
        let mut preceding = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let message = self
                .output
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|error| {
                    panic!("ACP response timed out ({error}). Received {preceding:?}")
                });
            assert_eq!(message["jsonrpc"], "2.0");
            if matched(&message) {
                return (message, preceding);
            }
            preceding.push(message);
        }
    }

    fn response(&self, id: u64) -> (Value, Vec<Value>) {
        self.wait_for(|message| message["id"] == id)
    }

    fn initialize(&mut self) {
        self.request(
            1,
            "initialize",
            json!({"protocolVersion":1,"clientCapabilities":{}}),
        );
        let (response, _) = self.response(1);
        assert_eq!(response["result"]["protocolVersion"], 1);
        assert_eq!(response["result"]["agentInfo"]["name"], "alsvith");
        assert_eq!(response["result"]["agentCapabilities"]["loadSession"], true);
    }

    fn new_session(&mut self, id: u64, cwd: &Path) -> String {
        self.request(id, "session/new", json!({"cwd":cwd,"mcpServers":[]}));
        let (response, _) = self.response(id);
        response["result"]["sessionId"]
            .as_str()
            .unwrap_or_else(|| panic!("{response}"))
            .to_owned()
    }

    fn permission(&self) -> (Value, Vec<Value>) {
        self.wait_for(|message| message["method"] == "session/request_permission")
    }

    fn finish(mut self) {
        drop(self.input.take());
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "ACP exited with {status}");
                return;
            }
            assert!(
                Instant::now() < deadline,
                "ACP stayed open after client EOF"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn update(message: &Value, kind: &str) -> bool {
    message["method"] == "session/update" && message["params"]["update"]["sessionUpdate"] == kind
}

#[test]
fn editor_streams_a_review_and_resumes_the_saved_transcript() {
    let (fixture, provider) = Fixture::new(vec![
        chat_call(
            "files_replace",
            json!({"path":"note.md","old":"Before","new":"After"}),
            true,
        ),
        chat_call("files_read", json!({"path":"note.md"}), true),
        chat_text("Updated in the editor."),
        chat_text("Continued the saved conversation."),
    ]);
    fixture.config("openai_compatible");
    let workspace = fixture.workspace();
    let note = workspace.join("note.md");
    fs::write(&note, "Before the review.\n").unwrap();

    let mut editor = Editor::start(&fixture);
    editor.initialize();
    editor.request(
        2,
        "session/new",
        json!({"cwd":workspace,"mcpServers":[{
            "name":"unconfigured","command":"mcp-fixture-missing","args":[],"env":[]
        }]}),
    );
    let (rejected, _) = editor.response(2);
    assert_eq!(rejected["error"]["code"], -32602);
    assert!(
        rejected["error"]["message"]
            .as_str()
            .unwrap()
            .contains("must match")
    );

    let session = editor.new_session(3, &workspace);
    editor.request(4, "session/prompt", json!({"sessionId":session,"prompt":[
        {"type":"text","text":"Edit the attached note."},
        {"type":"resource_link","name":"note.md","uri":url::Url::from_file_path(&note).unwrap().as_str()},
        {"type":"image","mimeType":"image/png","data":PNG}
    ]}));
    let (review, before) = editor.permission();
    let call = &review["params"]["toolCall"];
    let call_id = &call["toolCallId"];
    assert_eq!(review["params"]["sessionId"], session);
    assert_eq!(call["kind"], "edit");
    assert!(
        call["content"][0]["content"]["text"]
            .as_str()
            .unwrap()
            .contains("+After the review.")
    );
    assert!(before.iter().any(|message| update(message, "tool_call")
        && message["params"]["update"]["toolCallId"] == *call_id));
    assert_eq!(fs::read_to_string(&note).unwrap(), "Before the review.\n");

    editor.send(
        json!({"jsonrpc":"2.0","id":review["id"],"result":{"outcome":{
            "outcome":"selected","optionId":"allow-once"
        }}}),
    );
    let (result, output) = editor.response(4);
    assert_eq!(result["result"]["stopReason"], "end_turn", "{result}");
    assert!(output.iter().any(|message| {
        let tool = &message["params"]["update"];
        update(message, "tool_call") && tool["kind"] == "read" && tool["toolCallId"] != *call_id
    }));
    assert!(
        output
            .iter()
            .any(|message| update(message, "tool_call_update")
                && message["params"]["update"]["toolCallId"] == *call_id
                && message["params"]["update"]["status"] == "completed")
    );
    assert_eq!(agent_text(&output), "Updated in the editor.");
    assert_eq!(fs::read_to_string(&note).unwrap(), "After the review.\n");
    editor.finish();

    let mut editor = Editor::start(&fixture);
    editor.initialize();
    let unrelated = workspace.join("unrelated");
    fs::create_dir(&unrelated).unwrap();
    editor.request(
        5,
        "session/load",
        json!({"sessionId":session,"cwd":unrelated,"mcpServers":[]}),
    );
    let (wrong_scope, replay) = editor.response(5);
    assert!(wrong_scope["error"].is_object() && replay.is_empty());

    editor.request(
        6,
        "session/load",
        json!({"sessionId":session,"cwd":workspace,"mcpServers":[]}),
    );
    let (loaded, replay) = editor.response(6);
    assert!(loaded["result"].is_object(), "{loaded}");
    assert!(replay.iter().any(|message| {
        update(message, "user_message_chunk")
            && message["params"]["update"]["content"]["text"]
                .as_str()
                .is_some_and(|text| text.contains("Edit the attached note."))
    }));
    assert!(
        replay
            .iter()
            .any(|message| update(message, "user_message_chunk")
                && message["params"]["update"]["content"]["data"] == PNG)
    );
    assert_eq!(agent_text(&replay), "Updated in the editor.");

    let queued: Value = serde_json::from_str(&successful(
        fixture
            .app()
            .args([
                "run",
                "--resume",
                &session,
                "--enqueue",
                "--json",
                "A request from the terminal.",
            ])
            .output()
            .unwrap(),
    ))
    .unwrap();
    editor.request(
        7,
        "session/prompt",
        json!({"sessionId":session,"prompt":[{"type":"text","text":"A prompt while the queue is busy."}]}),
    );
    let (busy, _) = editor.response(7);
    assert!(
        busy["error"]["message"]
            .as_str()
            .unwrap()
            .contains("other work waiting")
    );
    let receipts: Vec<Value> = serde_json::from_str(&successful(
        fixture
            .app()
            .args(["queue", "list", &session, "--json"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(receipts[0]["request_id"], queued["request_id"]);
    assert_eq!(receipts[0]["status"], "queued");
    assert!(receipts.iter().any(|receipt| receipt["prompt_preview"]
        == "A prompt while the queue is busy."
        && receipt["status"] == "cancelled"));
    successful(
        fixture
            .app()
            .args(["queue", "cancel", queued["request_id"].as_str().unwrap()])
            .output()
            .unwrap(),
    );

    editor.request(
        8,
        "session/prompt",
        json!({"sessionId":session,"prompt":[{"type":"text","text":"Continue."}]}),
    );
    let (continued, output) = editor.response(8);
    assert_eq!(continued["result"]["stopReason"], "end_turn");
    assert_eq!(agent_text(&output), "Continued the saved conversation.");
    editor.request(9, "session/close", json!({"sessionId":session}));
    assert!(editor.response(9).0["result"].is_object());
    editor.finish();

    let requests = provider.join().unwrap();
    assert!(requests[0].body.to_string().contains("Before the review."));
    assert!(requests[0].body.to_string().contains(PNG));
    assert!(
        requests[3]
            .body
            .to_string()
            .contains("Updated in the editor.")
    );
}

#[test]
fn editor_disconnect_during_review_leaves_the_file_unmodified() {
    let (fixture, provider) = Fixture::new(vec![chat_call(
        "files_edit",
        json!({"path":"note.md","text":"Changes\n"}),
        true,
    )]);
    fixture.config("openai_compatible");
    let workspace = fixture.workspace();
    let mut editor = Editor::start(&fixture);
    editor.initialize();
    let session = editor.new_session(2, &workspace);
    editor.request(
        3,
        "session/prompt",
        json!({"sessionId":session,"prompt":[{"type":"text","text":"Write a note."}]}),
    );
    editor.permission();
    editor.finish();
    assert!(!workspace.join("note.md").exists());
    let receipts: Value = serde_json::from_str(&successful(
        fixture
            .app()
            .args(["queue", "list", &session, "--json"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(receipts[0]["status"], "cancelled");
    assert_eq!(provider.join().unwrap().len(), 1);
}

#[test]
fn editor_cancels_a_pending_edit_and_refuses_a_competing_prompt() {
    let (fixture, provider) = Fixture::new(vec![
        chat_call(
            "files_edit",
            json!({"path":"note.md","text":"Changes\n"}),
            true,
        ),
        chat_text("The editor can continue after cancellation."),
    ]);
    fixture.config("openai_compatible");
    let workspace = fixture.workspace();
    let mut editor = Editor::start(&fixture);
    editor.initialize();
    let session = editor.new_session(2, &workspace);
    let prompt = json!({"sessionId":session,"prompt":[{"type":"text","text":"Write a note."}]});
    editor.request(3, "session/prompt", prompt.clone());
    let (review, _) = editor.permission();
    editor.request(4, "session/prompt", prompt);
    assert!(
        editor.response(4).0["error"]["message"]
            .as_str()
            .unwrap()
            .contains("active prompt")
    );
    editor.send(json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":session}}));
    editor.send(
        json!({"jsonrpc":"2.0","id":review["id"],"result":{"outcome":{"outcome":"cancelled"}}}),
    );
    let (cancelled, _) = editor.response(3);
    assert_eq!(
        cancelled["result"]["stopReason"], "cancelled",
        "{cancelled}"
    );
    assert!(!workspace.join("note.md").exists());
    editor.request(
        5,
        "session/prompt",
        json!({"sessionId":session,"prompt":[{"type":"text","text":"Continue in chat."}]}),
    );
    let (continued, output) = editor.response(5);
    assert_eq!(continued["result"]["stopReason"], "end_turn", "{continued}");
    assert_eq!(
        agent_text(&output),
        "The editor can continue after cancellation."
    );
    editor.finish();
    assert_eq!(provider.join().unwrap().len(), 2);
}

fn agent_text(events: &[Value]) -> String {
    events
        .iter()
        .filter(|event| update(event, "agent_message_chunk"))
        .filter_map(|event| event["params"]["update"]["content"]["text"].as_str())
        .collect::<String>()
}
