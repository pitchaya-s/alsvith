use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Command, Output},
    thread,
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

#[path = "cli/acp.rs"]
mod acp;
#[path = "cli/agents.rs"]
mod agents;
#[cfg(target_os = "linux")]
#[path = "cli/checks.rs"]
mod checks;
#[cfg(unix)]
#[path = "cli/code.rs"]
mod code;
#[cfg(unix)]
#[path = "cli/code_review.rs"]
mod code_review;
#[path = "cli/compaction.rs"]
mod compaction;
#[path = "cli/config.rs"]
mod config;
#[path = "cli/context.rs"]
mod context;
#[path = "cli/continuing.rs"]
mod continuing;
#[path = "cli/guidance.rs"]
mod guidance;
#[path = "cli/mcp_server.rs"]
mod mcp_server;
#[path = "cli/pictures.rs"]
mod pictures;
#[path = "cli/plugins.rs"]
mod plugins;
#[cfg(target_os = "linux")]
#[path = "cli/process.rs"]
mod process;
#[path = "cli/prompt_files.rs"]
mod prompt_files;
#[path = "cli/queue.rs"]
mod queue;
#[path = "cli/recovery.rs"]
mod recovery;
#[path = "cli/resilience.rs"]
mod resilience;
#[cfg(target_os = "linux")]
#[path = "cli/review.rs"]
mod review;
#[path = "cli/search.rs"]
mod search;
#[path = "cli/shell.rs"]
mod shell;
#[cfg(unix)]
#[path = "cli/store.rs"]
mod store;
#[path = "cli/structured.rs"]
mod structured;
#[cfg(target_os = "linux")]
#[path = "cli/tools.rs"]
mod tools;
#[cfg(unix)]
#[path = "cli/worktrees.rs"]
mod worktrees;

struct Request {
    route: String,
    headers: String,
    body: Value,
}

struct Fixture {
    root: TempDir,
    endpoint: String,
}

impl Fixture {
    fn new(frames: Vec<String>) -> (Self, thread::JoinHandle<Vec<Request>>) {
        Self::with_replies(
            frames
                .into_iter()
                .map(|body| ("text/event-stream", body))
                .collect(),
        )
    }

    fn with_replies(
        replies: Vec<(&'static str, String)>,
    ) -> (Self, thread::JoinHandle<Vec<Request>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = thread::spawn(move || serve(listener, replies));
        (
            Self {
                root: tempdir().unwrap(),
                endpoint,
            },
            server,
        )
    }

    fn config(&self, kind: &str) -> PathBuf {
        let path = self.root.path().join("config.lua");
        let extra = if kind == "openai_compatible" {
            "tool_mode = 'compatible'"
        } else {
            "credential = 'env:ALSVITH_FIXTURE_KEY'"
        };
        fs::write(
            &path,
            format!(
                r#"local settings = {{
  providers = {{ fixture = {{
    kind = '{kind}', model = 'fixture-model',
    base_url = '{}', context_window = 16384, {extra},
  }} }},
  agents = {{ general = {{ budgets = {{ wall_seconds = 15 }} }} }},
  profiles = {{ general = {{ agent = 'general', provider = 'fixture' }} }},
}}
return settings
"#,
                self.endpoint
            ),
        )
        .unwrap();
        path
    }

    fn app(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_alsvth"));
        command
            .arg("--config")
            .arg(self.root.path().join("config.lua"))
            .arg("--data-dir")
            .arg(self.root.path().join("data"))
            .env("ALSVITH_FIXTURE_KEY", "test-provider-key")
            .env_remove("ALSVITH_MODEL")
            .env_remove("ALSVITH_PROFILE");
        command
    }

    fn workspace(&self) -> PathBuf {
        let root = self.root.path().join("workspace");
        fs::create_dir_all(&root).unwrap();
        root
    }
}

fn serve(listener: TcpListener, frames: Vec<(&'static str, String)>) -> Vec<Request> {
    listener.set_nonblocking(true).unwrap();
    let mut requests = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(18);
    for (media, frame) in frames {
        let mut connection = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(5))
                }
                Err(error) => panic!("fixture did not receive its expected request: {error}"),
            }
        };
        connection
            .set_read_timeout(Some(Duration::from_secs(8)))
            .unwrap();
        connection
            .set_write_timeout(Some(Duration::from_secs(8)))
            .unwrap();
        requests.push(read_request(&connection));
        let content_type = if media.is_empty() {
            String::new()
        } else {
            format!("Content-Type: {media}\r\n")
        };
        let header = format!(
            "HTTP/1.1 200 OK\r\n{content_type}X-Request-Id: req_fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            frame.len()
        );
        connection.write_all(header.as_bytes()).unwrap();
        for bytes in frame.as_bytes().chunks(43) {
            if connection.write_all(bytes).is_err() {
                break;
            }
        }
    }
    requests
}

fn read_request(stream: &TcpStream) -> Request {
    let mut reader = BufReader::new(stream);
    let mut first = String::new();
    reader.read_line(&mut first).unwrap();
    let route = first.split_whitespace().nth(1).unwrap().to_owned();
    let mut headers = String::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
            break;
        }
        headers.push_str(&line);
    }
    // A GET request, such as a search, has no body.
    let len: usize = headers
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse().unwrap())
        })
        .unwrap_or(0);
    let mut bytes = vec![0; len];
    std::io::Read::read_exact(&mut reader, &mut bytes).unwrap();
    Request {
        route,
        headers,
        body: if len == 0 {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        },
    }
}

fn sse(frames: &[Value]) -> String {
    frames
        .iter()
        .map(|frame| format!("data: {frame}\r\n\r\n"))
        .collect()
}

fn chat_text(text: &str) -> String {
    sse(&[
        json!({"choices":[{"delta":{"content":text},"finish_reason":null}]}),
        json!({"choices":[{"delta":{},"finish_reason":"stop"}]}),
    ]) + "data: [DONE]\n\n"
}

fn chat_call(name: &str, arguments: Value, done: bool) -> String {
    let text = arguments.to_string();
    let (first, second) = text.split_at(text.floor_char_boundary(text.len() / 2));
    let mut frame = sse(&[
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_demo","function":{"name":name,"arguments":first}}]},"finish_reason":null}]}),
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":second}}]},"finish_reason":null}]}),
        json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}),
    ]);
    if done {
        frame.push_str("data: [DONE]\n\n");
    }
    frame
}

fn successful(output: Output) -> String {
    assert!(
        output.status.success(),
        "exit {}\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn events(output: &[u8]) -> Vec<Value> {
    String::from_utf8_lossy(output)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn compatible_streams_survive_restart_and_search_export_delete() {
    let (fixture, server) = Fixture::new(vec![
        chat_text("The library opens Tuesday."),
        chat_text("At 9 a.m."),
    ]);
    fixture.config("openai_compatible");
    let output = fixture
        .app()
        .args(["run", "--json", "Find the library schedule"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let projection = events(&output.stdout);
    let id = projection[0]["session_id"].as_str().unwrap();
    assert!(
        projection
            .iter()
            .any(|event| event["event"] == "text_delta" && event["sequence"].is_null())
    );
    assert_eq!(projection.last().unwrap()["outcome"], "completed");
    let durable: Vec<_> = projection
        .iter()
        .filter_map(|event| event["sequence"].as_u64())
        .collect();
    assert!(durable.windows(2).all(|window| window[0] + 1 == window[1]));
    assert!(
        successful(
            fixture
                .app()
                .args(["run", "--resume", id, "What time?"])
                .output()
                .unwrap()
        )
        .contains("At 9 a.m.")
    );
    let requests = server.join().unwrap();
    assert_eq!(requests[1].route, "/v1/chat/completions");
    assert!(
        requests[1].body["messages"]
            .to_string()
            .contains("The library opens Tuesday.")
    );
    let hits: Value = serde_json::from_str(&successful(
        fixture
            .app()
            .args(["sessions", "search", "--json", "library"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(hits.as_array().unwrap().len(), 1);
    assert_eq!(hits[0]["session_id"], id);
    assert_eq!(hits[0]["title"], "Find the library schedule");
    let messages = successful(
        fixture
            .app()
            .args(["sessions", "search", "--messages", "library"])
            .output()
            .unwrap(),
    );
    assert_eq!(messages.lines().count(), 2);
    let export = successful(
        fixture
            .app()
            .args(["sessions", "export", id])
            .output()
            .unwrap(),
    );
    assert!(!export.contains("library"));
    let first_page = successful(
        fixture
            .app()
            .args(["sessions", "export", id, "--limit", "3"])
            .output()
            .unwrap(),
    );
    let first_events = events(first_page.as_bytes());
    assert_eq!(first_events.len(), 3);
    let cursor = first_events.last().unwrap()["sequence"]
        .as_i64()
        .unwrap()
        .to_string();
    let second_page = successful(
        fixture
            .app()
            .args(["sessions", "export", id, "--after", &cursor])
            .output()
            .unwrap(),
    );
    assert_eq!(first_page + second_page.as_str(), export);
    let full = successful(
        fixture
            .app()
            .args(["sessions", "export", id, "--include-content"])
            .output()
            .unwrap(),
    );
    assert!(full.contains("library"));
    successful(
        fixture
            .app()
            .args(["sessions", "delete", id, "--yes"])
            .output()
            .unwrap(),
    );
    assert!(!successful(fixture.app().args(["sessions", "list"]).output().unwrap()).contains(id));
}

#[cfg(unix)]
#[test]
fn workspace_research_returns_provenance_and_hides_excluded_files() {
    let (fixture, server) = Fixture::new(vec![
        chat_call("files_read", json!({"path":"schedule.md"}), true),
        chat_text("Tuesday at 9 a.m. [schedule.md]"),
    ]);
    fixture.config("openai_compatible");
    let workspace = fixture.workspace();
    fs::write(workspace.join("schedule.md"), "Tuesday at 9 a.m.\n").unwrap();
    fs::write(workspace.join(".env"), "ignored test data").unwrap();
    let stdout = successful(
        fixture
            .app()
            .arg("--workspace")
            .arg(&workspace)
            .args(["run", "--json", "Summarize the schedule"])
            .output()
            .unwrap(),
    );
    let projection = events(stdout.as_bytes());
    assert!(
        projection
            .iter()
            .any(|event| event["event"] == "tool_finished"
                && event["result"]["source"] == "schedule.md"
                && event["result"]["status"] == "completed")
    );
    let requests = server.join().unwrap();
    assert!(
        requests[1].body["messages"]
            .to_string()
            .contains("Tuesday at 9 a.m.")
    );
    assert!(
        !requests[1].body["messages"]
            .to_string()
            .contains("ignored test data")
    );
}

#[cfg(target_os = "linux")]
#[test]
fn headless_edits_block_without_mutating_and_incomplete_calls_never_dispatch() {
    let proposal = json!({"path":"brief.md","text":"A synthetic brief\n"});
    let (fixture, server) = Fixture::new(vec![
        chat_call("files_edit", proposal.clone(), true),
        chat_call("files_edit", proposal, false),
    ]);
    fixture.config("openai_compatible");
    let workspace = fixture.workspace();
    let run = |prompt| {
        fixture
            .app()
            .arg("--workspace")
            .arg(&workspace)
            .args(["run", "--json", prompt])
            .output()
            .unwrap()
    };
    let blocked = run("Save the brief");
    assert_eq!(
        blocked.status.code(),
        Some(3),
        "{}",
        String::from_utf8_lossy(&blocked.stderr)
    );
    let projection = events(&blocked.stdout);
    assert!(
        projection
            .iter()
            .any(|event| event["event"] == "approval_required")
    );
    assert!(
        !projection
            .iter()
            .any(|event| event["event"] == "tool_started")
    );

    let interrupted = run("Incomplete stream fixture");
    assert_eq!(interrupted.status.code(), Some(4));
    let projection = events(&interrupted.stdout);
    assert!(
        !projection
            .iter()
            .any(|event| event["event"] == "tool_started" || event["event"] == "approval_required")
    );
    assert!(!Path::new(&workspace).join("brief.md").exists());
    assert_eq!(server.join().unwrap().len(), 2);
}

#[test]
fn openai_responses_uses_native_events_and_redacts_credential_from_split_deltas() {
    let body = sse(&[
        json!({"type":"response.output_text.delta","delta":"hello test-pro"}),
        json!({"type":"response.output_text.delta","delta":"vider-key"}),
        json!({"type":"response.completed","response":{"status":"completed","output":[
            {"type":"message","content":[{"type":"output_text","text":"hello test-provider-key"}]}
        ],"usage":{"input_tokens":12,"output_tokens":3}}}),
    ]);
    for media in ["text/event-stream", "", "text/plain", "broken"] {
        assert_responses_stream(media, &body);
    }
}

fn assert_responses_stream(media: &'static str, body: &str) {
    let (fixture, server) = Fixture::with_replies(vec![(media, format!("\u{feff}{body}"))]);
    fixture.config("openai_responses");
    let stdout = successful(
        fixture
            .app()
            .args(["run", "--json", "Hello"])
            .output()
            .unwrap(),
    );
    assert!(!stdout.contains("test-provider-key"));
    let projection = events(stdout.as_bytes());
    assert!(
        projection
            .iter()
            .any(|event| event["response"]["text"] == "hello [redacted]")
    );
    let request = server.join().unwrap().remove(0);
    assert_eq!(request.route, "/v1/responses");
    assert_eq!(request.body["store"], false);
    assert!(request.headers.contains("Bearer test-provider-key"));
}

#[test]
fn openai_responses_accepts_a_valid_completed_json_response() {
    let body = json!({"object":"response","status":"completed","output":[
        {"type":"message","content":[{"type":"output_text","text":"Reply test-provider-key"}]}
    ]});
    for media in ["Application/JSON; charset=utf-8", ""] {
        let (fixture, server) = Fixture::with_replies(vec![(media, body.to_string())]);
        fixture.config("openai_responses");
        let stdout = successful(
            fixture
                .app()
                .args(["run", "--json", "Hello"])
                .output()
                .unwrap(),
        );
        assert!(!stdout.contains("test-provider-key"));
        assert!(
            events(stdout.as_bytes())
                .iter()
                .any(|event| event["response"]["text"] == "Reply [redacted]")
        );
        let request = server.join().unwrap().remove(0);
        assert_eq!(request.body["stream"], true);
        assert!(request.headers.contains("accept: text/event-stream"));
    }
}

#[test]
fn openai_responses_reports_empty_and_unrecognized_bodies_without_leaking_them() {
    for (body, reason) in [
        ("", "returned an empty body"),
        (
            "<html>test-provider-key</html>",
            "returned an unsupported response format",
        ),
    ] {
        let (fixture, server) = Fixture::with_replies(vec![("", body.into())]);
        fixture.config("openai_responses");
        let output = fixture
            .app()
            .args(["run", "--json", "Hello"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(4));
        let log = String::from_utf8(output.stdout).unwrap();
        assert!(log.contains(reason), "{log}");
        assert!(log.contains("HTTP 200, content type missing or invalid, request req_fixture"));
        assert!(!log.contains("test-provider-key"));
        assert!(!log.contains("tool_started"));
        assert_eq!(server.join().unwrap().len(), 1);
    }
}

#[test]
fn unexpected_openai_json_reports_protocol_metadata_and_hides_response_text() {
    let body =
        json!({"error":{"code":"fixture_failure","param":"model","message":"test-provider-key"}});
    let (fixture, server) =
        Fixture::with_replies(vec![("application/problem+json", body.to_string())]);
    fixture.config("openai_responses");
    let output = fixture
        .app()
        .args(["run", "--json", "Hello"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(4));
    let log = String::from_utf8(output.stdout).unwrap();
    assert!(log.contains("fixture_failure"));
    assert!(log.contains("req_fixture"));
    assert!(log.contains("application/problem+json"));
    assert!(!log.contains("test-provider-key"));
    assert!(!log.contains("tool_started"));
    assert_eq!(server.join().unwrap().len(), 1);
}

#[cfg(unix)]
#[test]
fn anthropic_streams_summaries_and_round_trips_signed_tool_context() {
    let summary = "Read the note to verify its contents.";
    let signature = "fixture-thinking-signature";
    let (fixture, server) = Fixture::new(vec![
        sse(&[
            json!({"type":"message_start","message":{"usage":{"input_tokens":20}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":summary}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":signature}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"redacted_thinking","data":"opaque-state"}}),
            json!({"type":"content_block_stop","index":1}),
            json!({"type":"content_block_start","index":2,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":2,"delta":{"type":"text_delta","text":"Checking the note."}}),
            json!({"type":"content_block_stop","index":2}),
            json!({"type":"content_block_start","index":3,"content_block":{"type":"tool_use","name":"files_read","id":"toolu_fixture","input":{}}}),
            json!({"type":"content_block_delta","index":3,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"note.md\"}"}}),
            json!({"type":"content_block_stop","index":3}),
            json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":10}}),
            json!({"type":"message_stop"}),
        ]),
        sse(&[
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Read the note."}}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}),
            json!({"type":"message_stop"}),
        ]),
    ]);
    let config = fixture.config("anthropic");
    let settings = fs::read_to_string(&config).unwrap().replace(
        "return settings",
        "settings.providers.fixture.reasoning_summary = 'auto'\n\
         settings.providers.fixture.reasoning_efforts = {'high'}\nreturn settings",
    );
    fs::write(&config, settings).unwrap();
    let root = fixture.workspace();
    fs::write(root.join("note.md"), "fixture").unwrap();
    let stdout = successful(
        fixture
            .app()
            .arg("--workspace")
            .arg(&root)
            .args(["--effort", "high", "run", "--json", "Read note.md"])
            .output()
            .unwrap(),
    );
    assert!(stdout.contains("Read the note."));
    let events = events(stdout.as_bytes());
    assert!(
        events
            .iter()
            .any(|event| event["event"] == "reasoning_summary_delta" && event["text"] == summary)
    );
    assert!(events.iter().any(|event| event["event"] == "model_finished"
        && event["reasoning_summary"] == summary
        && event["response"]["text"] == "Checking the note."));
    let requests = server.join().unwrap();
    assert_eq!(requests[0].route, "/v1/messages");
    assert!(
        requests[0]
            .headers
            .contains("anthropic-version: 2023-06-01")
    );
    assert_eq!(
        requests[0].body["thinking"],
        json!({"type":"adaptive","display":"summarized"})
    );
    assert_eq!(requests[0].body["output_config"]["effort"], "high");
    assert_eq!(requests[1].body["output_config"]["effort"], "high");
    assert_eq!(
        requests[1].body["messages"][1]["content"],
        json!([
            {"type":"thinking","thinking":summary,"signature":signature},
            {"type":"redacted_thinking","data":"opaque-state"},
            {"type":"text","text":"Checking the note."},
            {"type":"tool_use","name":"files_read","id":"toolu_fixture","input":{"path":"note.md"}},
        ])
    );
    assert_eq!(
        requests[1].body["messages"][2]["content"][0]["tool_use_id"],
        "toolu_fixture"
    );
}

#[cfg(unix)]
#[test]
fn gemini_round_trips_function_calls_signatures_and_results() {
    let (fixture, server) = Fixture::new(vec![
        sse(&[json!({"candidates":[{"content":{"role":"model","parts":[
            {"functionCall":{"name":"files_read","id":"gemini-fixture","args":{"path":"note.md"}},"thoughtSignature":"signature"}
        ]},"finishReason":"STOP"}]})]),
        sse(&[
            json!({"candidates":[{"content":{"parts":[{"text":"Read the note."}]},"finishReason":"STOP"}]}),
        ]),
    ]);
    fixture.config("gemini");
    let root = fixture.workspace();
    fs::write(root.join("note.md"), "fixture").unwrap();
    let stdout = successful(
        fixture
            .app()
            .arg("--workspace")
            .arg(&root)
            .args(["run", "Read note.md"])
            .output()
            .unwrap(),
    );
    assert!(stdout.contains("Read the note."));
    let request = server.join().unwrap().remove(1);
    assert_eq!(
        request.route,
        "/v1/models/fixture-model:streamGenerateContent?alt=sse"
    );
    assert_eq!(
        request.body["contents"][1]["parts"][0]["thoughtSignature"],
        "signature"
    );
    assert_eq!(
        request.body["contents"][2]["parts"][0]["functionResponse"]["id"],
        "gemini-fixture"
    );
}

#[cfg(unix)]
#[test]
fn explicit_text_attachment_works_without_model_tool_support() {
    let (fixture, server) = Fixture::new(vec![chat_text("Tuesday.")]);
    let config = fixture.config("openai_compatible");
    fs::write(
        &config,
        fs::read_to_string(&config)
            .unwrap()
            .replace("tool_mode = 'compatible',", ""),
    )
    .unwrap();
    let workspace = fixture.workspace();
    fs::write(
        workspace.join("schedule.csv"),
        "date,meeting\nTuesday,review\n",
    )
    .unwrap();
    let stdout = successful(
        fixture
            .app()
            .arg("--workspace")
            .arg(&workspace)
            .args(["run", "--attach", "schedule.csv", "When is the review?"])
            .output()
            .unwrap(),
    );
    assert!(stdout.contains("Tuesday."));
    let request = server.join().unwrap().remove(0);
    assert!(request.body["tools"].is_null());
    let source = request.body["messages"][1]["content"].as_str().unwrap();
    assert!(source.contains("schedule.csv") && source.contains("Tuesday,review"));
}

#[test]
fn configured_skill_reaches_the_model_only_when_invoked() {
    let (fixture, server) = Fixture::new(vec![chat_text("Done.")]);
    let config = fixture.config("openai_compatible");
    let mut contents = fs::read_to_string(&config).unwrap();
    contents = contents.replace(
        "return settings",
        r#"
settings.commands = { brief = { kind = "skill", skill = "brief" } }
settings.ui = { keys = { global = { ["ctrl+b"] = "command.brief" } } }
return settings
"#,
    );
    fs::write(config, contents).unwrap();
    let directory = fixture.root.path().join("skills/brief");
    fs::create_dir_all(&directory).unwrap();
    fs::write(
        directory.join("SKILL.md"),
        "---\nname: brief\ndescription: Synthetic brief\n---\nList only the important decisions.",
    )
    .unwrap();
    let output = successful(
        fixture
            .app()
            .args(["invoke", "brief", "Summarize the meeting"])
            .output()
            .unwrap(),
    );
    assert!(output.contains("Done."));
    let request = server.join().unwrap().remove(0);
    assert!(
        request.body["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("List only the important decisions.")
    );
    assert_eq!(
        request.body["messages"][1]["content"],
        "Summarize the meeting"
    );
}
