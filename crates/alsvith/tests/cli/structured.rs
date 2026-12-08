use uuid::Uuid;

use super::*;

const ANSWER: &str = r#"{"day":"Tuesday","confirmed":true}"#;

fn schema(fixture: &Fixture) -> (PathBuf, Value) {
    let path = fixture.root.path().join("answer.json");
    let schema = json!({
        "type": "object",
        "properties": {
            "day": {"type": "string"},
            "confirmed": {"$ref": "#/$defs/confirmation"},
        },
        "$defs": {"confirmation": {"type": "boolean"}},
        "required": ["day", "confirmed"],
        "additionalProperties": false,
    });
    fs::write(&path, schema.to_string()).unwrap();
    (path, schema)
}

/// Write the fixture configuration with the schema sent on every request, tools or not.
fn send_schema_with_every_request(fixture: &Fixture, kind: &str) {
    let path = fixture.config(kind);
    let text = fs::read_to_string(&path).unwrap();
    let pinned = text.replacen(
        "context_window = 16384,",
        "context_window = 16384, structured_output = 'schema',",
        1,
    );
    assert_ne!(pinned, text);
    fs::write(path, pinned).unwrap();
}

#[test]
fn final_output_uses_each_native_schema_field_and_plain_stdout_is_json() {
    let openai = sse(&[json!({
        "type": "response.completed",
        "response": {
            "status": "completed",
            "output": [{"type": "message", "content": [{"type": "output_text", "text": ANSWER}]}],
        },
    })]);
    let anthropic = sse(&[
        json!({"type": "content_block_delta", "delta": {"type": "text_delta", "text": ANSWER}}),
        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}}),
        json!({"type": "message_stop"}),
    ]);
    let gemini = sse(&[json!({
        "candidates": [{"content": {"parts": [{"text": ANSWER}]}, "finishReason": "STOP"}],
    })]);
    for (kind, field, response) in [
        ("openai_responses", "/text/format/schema", openai),
        (
            "openai_compatible",
            "/response_format/json_schema/schema",
            chat_text(ANSWER),
        ),
        ("anthropic", "/output_config/format/schema", anthropic),
        ("gemini", "/generationConfig/responseJsonSchema", gemini),
    ] {
        let (fixture, server) = Fixture::new(vec![response]);
        send_schema_with_every_request(&fixture, kind);
        let (path, schema) = schema(&fixture);
        let response = successful(
            fixture
                .app()
                .args(["run", "--output-schema"])
                .arg(path)
                .arg("Extract the meeting schedule.")
                .output()
                .unwrap(),
        );
        assert_eq!(response.lines().count(), 1, "{kind}");
        assert_eq!(
            serde_json::from_str::<Value>(&response).unwrap(),
            serde_json::from_str::<Value>(ANSWER).unwrap(),
            "{kind}",
        );
        let request = server.join().unwrap().remove(0);
        assert_eq!(request.body.pointer(field), Some(&schema), "{kind}");
    }
}

#[test]
fn malformed_and_out_of_schema_text_do_not_enter_the_transcript() {
    let (fixture, server) = Fixture::new(vec![
        chat_text("Monday, confirmed."),
        chat_text("Still Monday, still confirmed."),
        chat_text(r#"{"day":"Monday","confirmed":"true"}"#),
        chat_text(r#"{"day":"Monday","confirmed":"yes"}"#),
    ]);
    fixture.config("openai_compatible");
    let (path, schema) = schema(&fixture);
    for detail in [
        "is not valid JSON",
        "does not match the requested JSON schema",
    ] {
        let result = fixture
            .app()
            .args(["run", "--json", "--output-schema"])
            .arg(&path)
            .arg("Extract the meeting schedule.")
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(4));
        let events = events(&result.stdout);
        let last = events.last().unwrap();
        assert_eq!(last["event"], "run_finished");
        assert_eq!(last["outcome"], "failed");
        assert!(last["detail"].as_str().unwrap().contains(detail));
        assert!(last.get("structured_output").is_none());
        assert!(
            !events.iter().any(|event| {
                event["event"] == "text_delta" || event["event"] == "model_finished"
            })
        );
    }
    // Each turn drafts with tools on offer, then asks once for the format with none.
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 4);
    for (draft, formatting) in [(&requests[0], &requests[1]), (&requests[2], &requests[3])] {
        assert!(draft.body.get("response_format").is_none());
        assert!(!draft.body["tools"].as_array().unwrap().is_empty());
        assert!(
            draft.body["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains(&schema.to_string())
        );
        assert_eq!(
            formatting.body["response_format"]["json_schema"]["schema"],
            schema
        );
        assert!(formatting.body.get("tools").is_none());
        let messages = formatting.body["messages"].as_array().unwrap();
        assert_eq!(messages[messages.len() - 2]["role"], "assistant");
        assert!(
            messages[messages.len() - 1]["content"]
                .as_str()
                .unwrap()
                .contains("as a JSON value that matches the required schema")
        );
    }
}

#[test]
fn queued_schema_survives_file_removal_and_the_committed_value_replays() {
    let (fixture, server) = Fixture::new(vec![chat_text(ANSWER)]);
    fixture.config("openai_compatible");
    let (path, schema) = schema(&fixture);
    let id = Uuid::new_v4().to_string();
    let queued = successful(
        fixture
            .app()
            .args([
                "run",
                "--json",
                "--enqueue",
                "--request-id",
                &id,
                "--output-schema",
            ])
            .arg(&path)
            .arg("Extract tomorrow's schedule.")
            .output()
            .unwrap(),
    );
    assert_eq!(
        serde_json::from_str::<Value>(&queued).unwrap()["status"],
        "queued"
    );
    fs::remove_file(path).unwrap();
    let completed = successful(
        fixture
            .app()
            .args(["queue", "run", &id, "--json"])
            .output()
            .unwrap(),
    );
    let committed = events(completed.as_bytes()).pop().unwrap();
    assert_eq!(committed["outcome"], "completed");
    assert_eq!(
        committed["structured_output"],
        serde_json::from_str::<Value>(ANSWER).unwrap()
    );
    assert!(committed["sequence"].as_i64().unwrap() > 0);
    let replay = successful(
        fixture
            .app()
            .args(["sessions", "export", &id, "--include-content"])
            .output()
            .unwrap(),
    );
    assert_eq!(events(replay.as_bytes()).last(), Some(&committed));
    // The saved schema still reaches the model after its file is gone.
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0].body["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains(&schema.to_string())
    );
}

#[cfg(unix)]
#[test]
fn a_tool_call_continues_to_a_validated_result_without_streaming_prose() {
    let (fixture, server) = Fixture::new(vec![
        chat_call("files_read", json!({"path":"schedule.md"}), true),
        chat_text(ANSWER),
    ]);
    fixture.config("openai_compatible");
    let root = fixture.workspace();
    fs::write(root.join("schedule.md"), "Review confirmed for Tuesday.").unwrap();
    let (path, schema) = schema(&fixture);
    let stdout = successful(
        fixture
            .app()
            .arg("--workspace")
            .arg(root)
            .args(["run", "--json", "--output-schema"])
            .arg(path)
            .arg("Read schedule.md and give the meeting details.")
            .output()
            .unwrap(),
    );
    let outcome = events(stdout.as_bytes());
    assert!(
        outcome
            .iter()
            .any(|event| event["event"] == "tool_finished")
    );
    assert_eq!(
        outcome.last().unwrap()["structured_output"]["day"],
        "Tuesday"
    );
    let requests = server.join().unwrap();
    assert!(
        requests[1].body["messages"]
            .to_string()
            .contains("Review confirmed for Tuesday.")
    );
    // A constrained reply could not have called the tool. The answer matched, so no
    // formatting request followed.
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert!(request.body.get("response_format").is_none());
        assert!(
            request.body["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains(&schema.to_string())
        );
    }
}

#[cfg(unix)]
#[test]
fn a_draft_in_the_wrong_form_is_reformatted_once_and_its_usage_is_counted() {
    let usage = |input: u64, output: u64| {
        format!(
            "data: {}\n\n",
            json!({"choices":[], "usage":{"prompt_tokens":input, "completion_tokens":output}})
        )
    };
    let with_usage = |frame: String, input, output| {
        frame.replacen(
            "data: [DONE]",
            &format!("{}data: [DONE]", usage(input, output)),
            1,
        )
    };
    let (fixture, server) = Fixture::new(vec![
        chat_call("files_read", json!({"path":"schedule.md"}), true),
        with_usage(chat_text("The review is confirmed for Tuesday."), 100, 9),
        with_usage(chat_text(ANSWER), 120, 11),
    ]);
    let config = fixture.config("openai_compatible");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        text.replacen(
            "context_window = 16384,",
            "context_window = 16384, stream_usage = true,",
            1,
        ),
    )
    .unwrap();
    let root = fixture.workspace();
    fs::write(root.join("schedule.md"), "Review confirmed for Tuesday.").unwrap();
    let (path, schema) = schema(&fixture);
    let stdout = successful(
        fixture
            .app()
            .arg("--workspace")
            .arg(root)
            .args(["run", "--json", "--output-schema"])
            .arg(path)
            .arg("Read schedule.md and give the meeting details.")
            .output()
            .unwrap(),
    );
    let outcome = events(stdout.as_bytes());
    assert_eq!(
        outcome.last().unwrap()["structured_output"],
        serde_json::from_str::<Value>(ANSWER).unwrap()
    );
    // The transcript keeps the formatted answer, with the tokens of both requests.
    let answer = outcome
        .iter()
        .rev()
        .find(|event| event["event"] == "model_finished")
        .unwrap();
    assert_eq!(answer["response"]["text"], ANSWER);
    assert_eq!(answer["response"]["usage"]["input_tokens"], 220);
    assert_eq!(answer["response"]["usage"]["output_tokens"], 20);
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(requests[1].body.get("response_format").is_none());
    assert_eq!(
        requests[2].body["response_format"]["json_schema"]["schema"],
        schema
    );
    assert!(requests[2].body.get("tools").is_none());
    assert!(
        requests[2].body["messages"]
            .to_string()
            .contains("The review is confirmed for Tuesday.")
    );
}

#[test]
fn schemas_validate_references_locally_before_admission() {
    let (fixture, server) = Fixture::new(vec![]);
    fixture.config("openai_compatible");
    let (path, _) = schema(&fixture);
    fs::write(&path, r#"{"$ref":"https://example.invalid/schema.json"}"#).unwrap();
    let rejected = fixture
        .app()
        .args(["run", "--enqueue", "--output-schema"])
        .arg(path)
        .arg("Never admit this request.")
        .output()
        .unwrap();
    assert_eq!(rejected.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("references within the document"));
    assert!(!fixture.root.path().join("data").exists());
    assert!(server.join().unwrap().is_empty());
}

#[test]
fn structured_responses_mask_decoded_credentials_and_respect_refusals() {
    let response = |part: Value| {
        json!({
            "object": "response",
            "status": "completed",
            "output": [{"type": "message", "content": [part]}],
        })
        .to_string()
    };
    let (fixture, server) = Fixture::with_replies(vec![
        (
            "",
            response(json!({
                "type": "output_text",
                "text": r#"{"day":"test\u002dprovider\u002dkey","confirmed":true}"#,
            })),
        ),
        ("", response(json!({"type": "refusal", "refusal": ANSWER}))),
    ]);
    fixture.config("openai_responses");
    let (path, _) = schema(&fixture);
    let run = || {
        fixture
            .app()
            .args(["run", "--json", "--output-schema"])
            .arg(&path)
            .arg("Extract the meeting schedule.")
            .output()
            .unwrap()
    };
    let output = successful(run());
    assert!(!output.contains("test-provider-key"));
    assert_eq!(
        events(output.as_bytes()).last().unwrap()["structured_output"]["day"],
        "[redacted]",
    );
    let rejected = run();
    assert_eq!(rejected.status.code(), Some(4));
    let logged = events(&rejected.stdout);
    assert!(
        logged.last().unwrap()["detail"]
            .as_str()
            .unwrap()
            .contains("declined structured output")
    );
    assert!(logged.last().unwrap().get("structured_output").is_none());
    assert_eq!(server.join().unwrap().len(), 2);
}
