//! `alsvth mcp serve` as an MCP client sees it.

use super::*;
use std::{
    process::{Child, ChildStdin, Stdio},
    sync::mpsc::{self, Receiver},
};

struct Client {
    child: Child,
    input: Option<ChildStdin>,
    output: Receiver<Value>,
}

impl Client {
    fn start(fixture: &Fixture, workspace: &Path) -> Self {
        let mut child = fixture
            .app()
            .arg("--workspace")
            .arg(workspace)
            .args(["--policy", "ask-for-approval", "mcp", "serve"])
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
                    serde_json::from_str(&line).expect("stdout must contain only MCP messages");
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

    /// The next message that matches, with the messages that came before it.
    fn wait_for(&self, matched: impl Fn(&Value) -> bool) -> (Value, Vec<Value>) {
        let mut before = Vec::new();
        loop {
            let message = self
                .output
                .recv_timeout(Duration::from_secs(20))
                .unwrap_or_else(|_| panic!("no matching message after {before:?}"));
            if matched(&message) {
                return (message, before);
            }
            before.push(message);
        }
    }

    fn response(&self, id: u64) -> (Value, Vec<Value>) {
        self.wait_for(|message| message["id"] == id && message.get("method").is_none())
    }

    fn initialize(&mut self, capabilities: Value) -> Value {
        self.request(
            1,
            "initialize",
            json!({"protocolVersion":"2025-06-18","capabilities":capabilities,
                "clientInfo":{"name":"test-client","version":"1.0.0"}}),
        );
        let (response, _) = self.response(1);
        self.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        response
    }

    fn call(&mut self, id: u64, arguments: Value) -> (Value, Vec<Value>) {
        self.request(
            id,
            "tools/call",
            json!({"name":"alsvith","arguments":arguments,"_meta":{"progressToken":id}}),
        );
        self.response(id)
    }

    /// Closes the server's input, waits for it to exit, and returns what it sent last.
    fn finish(mut self) -> Vec<Value> {
        drop(self.input.take());
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "the MCP server exited with {status}");
                thread::sleep(Duration::from_millis(50));
                return self.output.try_iter().collect();
            }
            assert!(Instant::now() < deadline, "the MCP server did not exit");
            thread::sleep(Duration::from_millis(20));
        }
    }
}

fn user_messages(request: &Request) -> String {
    request.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user")
        .map(|message| message["content"].to_string())
        .collect()
}

#[test]
fn an_mcp_client_hands_alsvith_a_task_and_continues_the_conversation() {
    let (fixture, provider) = Fixture::new(vec![
        chat_text("Noted: the launch is on Friday."),
        chat_text("The launch is on Friday."),
    ]);
    fixture.config("openai_compatible");
    let workspace = fixture.workspace();
    let mut client = Client::start(&fixture, &workspace);

    let initialized = client.initialize(json!({}));
    assert_eq!(initialized["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(initialized["result"]["serverInfo"]["name"], "alsvith");
    assert_eq!(
        initialized["result"]["capabilities"]["tools"],
        json!({"listChanged": false})
    );
    // A client of a newer protocol learns that it should use `initialize`.
    client.request(2, "server/discover", json!({}));
    assert_eq!(client.response(2).0["error"]["code"], -32601);

    client.request(3, "tools/list", json!({}));
    let (listed, _) = client.response(3);
    let tools = listed["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["name"], "alsvith");
    assert_eq!(tools[0]["inputSchema"]["required"], json!(["prompt"]));

    let (first, notes) = client.call(
        4,
        json!({"prompt":"Remember that the launch is on Friday."}),
    );
    let result = &first["result"];
    assert_eq!(result["isError"], false, "{first}");
    assert_eq!(result["structuredContent"]["status"], "completed");
    assert_eq!(
        result["structuredContent"]["answer"],
        "Noted: the launch is on Friday."
    );
    assert_eq!(
        result["content"][0]["text"],
        "Noted: the launch is on Friday."
    );
    assert!(
        notes
            .iter()
            .any(|note| note["method"] == "notifications/progress"
                && note["params"]["progressToken"] == 4
                && note["params"]["message"] == "Working, step 1"),
        "{notes:?}"
    );
    let session = result["structuredContent"]["session_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let (second, _) = client.call(
        5,
        json!({"prompt":"When is the launch?","session_id":session}),
    );
    assert_eq!(second["result"]["structuredContent"]["session_id"], session);
    assert_eq!(
        second["result"]["content"][0]["text"],
        "The launch is on Friday."
    );

    // Mistakes in a call come back as tool errors the calling model can read.
    let (missing, _) = client.call(6, json!({"session_id":session}));
    assert_eq!(missing["result"]["isError"], true);
    let (unknown, _) = client.call(7, json!({"prompt":"Hi","model":"other"}));
    assert_eq!(unknown["result"]["isError"], true);
    client.request(8, "tools/call", json!({"name":"other","arguments":{}}));
    assert_eq!(client.response(8).0["error"]["code"], -32602);
    client.finish();

    let requests = provider.join().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(user_messages(&requests[1]).contains("Remember that the launch is on Friday."));
}

#[test]
fn an_mcp_client_reviews_an_edit_in_a_form_or_leaves_it_undone() {
    let (fixture, provider) = Fixture::new(vec![
        chat_call(
            "files_edit",
            json!({"path":"note.md","text":"Approved.\n"}),
            true,
        ),
        chat_text("Wrote the note."),
        chat_call(
            "files_edit",
            json!({"path":"other.md","text":"Unreviewed.\n"}),
            true,
        ),
    ]);
    fixture.config("openai_compatible");
    let workspace = fixture.workspace();

    let mut client = Client::start(&fixture, &workspace);
    client.initialize(json!({"elicitation":{}}));
    client.request(
        2,
        "tools/call",
        json!({"name":"alsvith","arguments":{"prompt":"Write the note."}}),
    );
    let (form, _) = client.wait_for(|message| message["method"] == "elicitation/create");
    let message = form["params"]["message"].as_str().unwrap();
    assert!(
        message.contains("files_edit") && message.contains("note.md"),
        "{message}"
    );
    assert_eq!(
        form["params"]["requestedSchema"]["required"],
        json!(["approve"])
    );
    client.send(json!({"jsonrpc":"2.0","id":form["id"],
        "result":{"action":"accept","content":{"approve":true}}}));
    let (done, _) = client.response(2);
    assert_eq!(
        done["result"]["structuredContent"]["status"], "completed",
        "{done}"
    );
    assert_eq!(
        fs::read_to_string(workspace.join("note.md")).unwrap(),
        "Approved.\n"
    );
    client.finish();

    // A client without forms cannot review, so the edit stays undone.
    let mut client = Client::start(&fixture, &workspace);
    client.initialize(json!({}));
    let (unreviewed, before) = client.call(2, json!({"prompt":"Write the other note."}));
    assert!(
        before
            .iter()
            .all(|message| message["method"] != "elicitation/create")
    );
    assert!(!workspace.join("other.md").exists(), "{unreviewed}");
    let result = &unreviewed["result"];
    assert_eq!(result["isError"], true);
    assert_eq!(result["structuredContent"]["status"], "blocked");
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(
        text.contains("files_edit requires an interactive review"),
        "{text}"
    );
    assert!(text.contains("forms"), "{text}");
    client.finish();
    assert_eq!(provider.join().unwrap().len(), 3);
}

#[test]
fn a_cancelled_call_withdraws_its_form_and_gets_no_answer() {
    let (fixture, provider) = Fixture::new(vec![chat_call(
        "files_edit",
        json!({"path":"note.md","text":"Never written.\n"}),
        true,
    )]);
    fixture.config("openai_compatible");
    let workspace = fixture.workspace();
    let mut client = Client::start(&fixture, &workspace);
    client.initialize(json!({"elicitation":{}}));
    client.request(
        2,
        "tools/call",
        json!({"name":"alsvith","arguments":{"prompt":"Write the note."}}),
    );
    let (form, _) = client.wait_for(|message| message["method"] == "elicitation/create");
    client.send(json!({"jsonrpc":"2.0","method":"notifications/cancelled",
        "params":{"requestId":2,"reason":"The user stopped the task."}}));
    let (withdrawn, before) = client.wait_for(|message| {
        message["method"] == "notifications/cancelled"
            && message["params"]["requestId"] == form["id"]
    });
    client.request(3, "ping", json!({}));
    let (pong, after) = client.response(3);
    assert_eq!(pong["result"], json!({}));
    let rest = client.finish();
    for message in before.iter().chain(&after).chain(&rest) {
        assert_ne!(message["id"], 2, "a cancelled call was answered: {message}");
    }
    assert!(withdrawn["params"]["reason"].is_string());
    assert!(!workspace.join("note.md").exists());
    assert_eq!(provider.join().unwrap().len(), 1);
}

#[test]
fn alsvith_reaches_its_own_server_after_probing_for_a_newer_protocol() {
    let (fixture, provider) = Fixture::new(Vec::new());
    let config = fixture.config("openai_compatible");
    let inner = json!([
        env!("CARGO_BIN_EXE_alsvth"),
        "--config",
        config,
        "--data-dir",
        fixture.root.path().join("inner-data"),
        "mcp",
        "serve",
    ]);
    let lua_list = inner
        .as_array()
        .unwrap()
        .iter()
        .map(|part| format!("{:?}", part.as_str().unwrap()))
        .collect::<Vec<_>>()
        .join(", ");
    let settings = fs::read_to_string(&config).unwrap().replace(
        "return settings",
        &format!("settings.mcp = {{ inner = {{ command = {{ {lua_list} }} }} }}\nreturn settings"),
    );
    fs::write(&config, settings).unwrap();
    let shown: Value = serde_json::from_str(&successful(
        fixture
            .app()
            .args(["mcp", "show", "inner", "--json"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(shown["state"], "connected", "{shown}");
    assert_eq!(shown["exposed_tools"], json!(["mcp__inner__alsvith"]));
    assert!(provider.join().unwrap().is_empty());
}

#[test]
fn an_mcp_client_answers_the_models_questions_in_a_form() {
    let (fixture, provider) = Fixture::new(vec![
        chat_call(
            "user_ask",
            json!({"questions":[
                {"id":"format", "prompt":"Choose a format.", "mode":"single", "choices":[
                    {"id":"outline", "label":"Outline"}, {"id":"prose", "label":"Prose"}
                ]}
            ]}),
            true,
        ),
        chat_text("An outline it is."),
    ]);
    fixture.config("openai_compatible");
    let workspace = fixture.workspace();
    let mut client = Client::start(&fixture, &workspace);
    client.initialize(json!({"elicitation":{}}));
    client.request(
        2,
        "tools/call",
        json!({"name":"alsvith","arguments":{"prompt":"Ask me about the format."}}),
    );
    let (form, _) = client.wait_for(|message| message["method"] == "elicitation/create");
    let schema = &form["params"]["requestedSchema"];
    assert_eq!(schema["required"], json!(["format"]));
    assert_eq!(schema["properties"]["format"]["oneOf"][1]["const"], "prose");
    client.send(json!({"jsonrpc":"2.0","id":form["id"],
        "result":{"action":"accept","content":{"format":"outline"}}}));
    let (done, _) = client.response(2);
    assert_eq!(done["result"]["content"][0]["text"], "An outline it is.");
    client.finish();

    let requests = provider.join().unwrap();
    let answered = requests[1].body["messages"].to_string();
    assert!(answered.contains("outline"), "{answered}");
}
