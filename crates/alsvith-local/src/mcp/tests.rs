use std::{collections::BTreeMap, time::Duration};

use alsvith_core::{ActionContext, ActionResult, Call, Effect};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

fn test_action(cancel: CancellationToken) -> ActionContext {
    ActionContext {
        effect_id: uuid::Uuid::new_v4(),
        cancel,
    }
}

use super::{
    RemoteServer, ServerConfig, headers::ParameterHeaders, http::EventStream, validate_config,
};

const FIXTURE_TIMEOUT: Duration = Duration::from_secs(5);

#[test]
fn sse_bounds_individual_messages_without_limiting_stream_lifetime() {
    let mut stream = EventStream::default();
    let mut count = 0;
    let message = vec![b'x'; 96 * 1024];
    for _ in 0..4 {
        let framed = [b"data: ", message.as_slice(), b"\n\n"].concat();
        stream
            .push::<()>(&framed, |data| {
                assert_eq!(data, message);
                count += 1;
                Ok(None)
            })
            .unwrap();
    }
    assert_eq!(count, 4);

    let unterminated = [b"data: ", message.as_slice(), b"\n"].concat();
    for _ in 0..2 {
        stream.push::<()>(&unterminated, |_| Ok(None)).unwrap();
    }
    let err = stream.push::<()>(&unterminated, |_| Ok(None)).unwrap_err();
    assert!(err.to_string().contains("event exceeds byte limit"));

    let err = EventStream::default()
        .push::<()>(&vec![b'x'; 300 * 1024], |_| Ok(None))
        .unwrap_err();
    assert!(err.to_string().contains("line exceeds byte limit"));
}

struct Post {
    socket: TcpStream,
    headers: BTreeMap<String, String>,
    body: Value,
}

impl Post {
    async fn next(listener: &TcpListener, method: &str) -> Self {
        let (mut socket, _) = timeout(FIXTURE_TIMEOUT, listener.accept())
            .await
            .unwrap()
            .unwrap();
        let mut request = Vec::new();
        let headers_end = loop {
            if let Some(at) = request.windows(4).position(|part| part == b"\r\n\r\n") {
                break at;
            }
            assert!(request.len() < 32 * 1024);
            assert_ne!(
                timeout(FIXTURE_TIMEOUT, socket.read_buf(&mut request))
                    .await
                    .unwrap()
                    .unwrap(),
                0
            );
        };
        let mut lines = std::str::from_utf8(&request[..headers_end])
            .unwrap()
            .split("\r\n");
        assert_eq!(lines.next(), Some("POST /mcp HTTP/1.1"));
        let headers: BTreeMap<_, _> = lines
            .map(|line| {
                let (name, value) = line.split_once(':').unwrap();
                (name.to_ascii_lowercase(), value.trim().to_owned())
            })
            .collect();
        assert_eq!(headers["accept"], "application/json, text/event-stream");
        let len = headers["content-length"].parse::<usize>().unwrap();
        let mut bytes = request.split_off(headers_end + 4);
        let buffered = bytes.len();
        assert!(buffered <= len);
        bytes.resize(len, 0);
        timeout(FIXTURE_TIMEOUT, socket.read_exact(&mut bytes[buffered..]))
            .await
            .unwrap()
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["jsonrpc"], "2.0");
        assert_eq!(body["method"], method);
        Self {
            socket,
            headers,
            body,
        }
    }

    async fn json(self, result: Value, headers: &str) {
        let reply = json!({"jsonrpc": "2.0", "id": self.body["id"], "result": result});
        self.respond(
            "200 OK",
            "application/json; charset=utf-8",
            &reply.to_string(),
            headers,
        )
        .await;
    }

    async fn respond(mut self, status: &str, content_type: &str, body: &str, headers: &str) {
        let bytes = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
            body.len()
        );
        self.socket.write_all(bytes.as_bytes()).await.unwrap();
    }
}

async fn fixture(tools: &[&str]) -> (TcpListener, ServerConfig) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let config = ServerConfig {
        url: Some(format!("http://{}/mcp", listener.local_addr().unwrap())),
        credential: None,
        enabled: true,
        tools: crate::config::ToolFilter::only(
            tools.iter().map(|name| (*name).to_owned()).collect(),
        ),
        ..ServerConfig::default()
    };
    (listener, config)
}

async fn modern_discovery(listener: &TcpListener) {
    let post = Post::next(listener, "server/discover").await;
    assert_eq!(post.headers["mcp-protocol-version"], "2026-07-28");
    assert_eq!(post.headers["mcp-method"], "server/discover");
    assert_eq!(
        post.body["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"],
        "2026-07-28"
    );
    assert_eq!(
        post.body["params"]["_meta"]["io.modelcontextprotocol/clientCapabilities"],
        json!({})
    );
    post.json(json!({"resultType":"complete", "supportedVersions":["2026-07-28"], "capabilities":{"tools":{}}}), "").await;
}

fn call(name: &str, arguments: Value) -> Call {
    Call {
        id: "test-call".into(),
        name: name.into(),
        arguments,
        continuation: None,
    }
}

#[test]
fn configuration_checks_cleartext_and_credential_references() {
    let mut config = ServerConfig {
        url: Some("https://example.com/mcp".into()),
        credential: Some("keyring:my-token".into()),
        enabled: true,
        tools: crate::config::ToolFilter::only(["read.item".into()].into()),
        ..ServerConfig::default()
    };
    assert!(validate_config("test", &config).is_ok());
    for url in [
        "http://example.com/mcp",
        "http://192.168.1.1/mcp",
        "http://127.0.0.1@evil.example/mcp",
        "https://@example.com",
        "https://example.com/?token=secret",
        "https:///example.com",
        "https://example.com/#fragment",
    ] {
        config.url = Some(url.into());
        assert!(validate_config("test", &config).is_err(), "accepted {url}");
    }
    for url in [
        "http://localhost:1234/mcp",
        "http://127.0.0.2/mcp",
        "http://[::1]/mcp",
    ] {
        config.url = Some(url.into());
        assert!(validate_config("test", &config).is_ok(), "rejected {url}");
    }
    config.credential = Some("plaintext-secret".into());
    let error = validate_config("test", &config).unwrap_err().to_string();
    assert!(!error.contains("plaintext-secret"));
}

#[tokio::test]
async fn startup_timeout_covers_discovery() {
    let (listener, mut config) = fixture(&["lookup"]).await;
    config.startup_timeout_sec = 1;
    let server = tokio::spawn(async move {
        let _request = Post::next(&listener, "server/discover").await;
        std::future::pending::<()>().await;
    });
    let error = RemoteServer::connect("test", &config, std::path::Path::new("."))
        .await
        .err()
        .expect("discovery should time out");
    server.abort();
    assert_eq!(error.to_string(), "MCP discovery timed out");
}

#[test]
fn stdio_requires_one_transport_and_distinct_environment_sources() {
    let mut config = ServerConfig {
        command: Some(vec!["server".into(), "--a literal argument".into()]),
        env_vars: ["MCP_TOKEN".into()].into(),
        ..ServerConfig::default()
    };
    assert!(validate_config("local", &config).is_ok());
    config.url = Some("https://example.com/mcp".into());
    assert!(
        validate_config("local", &config)
            .unwrap_err()
            .to_string()
            .contains("exactly one")
    );
    config.url = None;
    config
        .env_credentials
        .insert("MCP_TOKEN".into(), "env:HOST_MCP_TOKEN".into());
    assert!(
        validate_config("local", &config)
            .unwrap_err()
            .to_string()
            .contains("more than once")
    );
    config.env_vars.clear();
    assert!(validate_config("local", &config).is_ok());
    config.command = Some(vec![]);
    assert!(validate_config("local", &config).is_err());
}

#[tokio::test]
async fn tool_timeout_preserves_the_uncertain_effect() {
    let (listener, mut config) = fixture(&["lookup"]).await;
    config.tool_timeout_sec = 1;
    let (reached, dispatched) = oneshot::channel();
    let server = tokio::spawn(async move {
        modern_discovery(&listener).await;
        Post::next(&listener, "tools/list")
            .await
            .json(
                json!({"resultType":"complete","tools":[
                    {"name":"lookup","inputSchema":{"type":"object"}}
                ]}),
                "",
            )
            .await;
        let _request = Post::next(&listener, "tools/call").await;
        reached.send(()).unwrap();
        std::future::pending::<()>().await;
    });
    let remote = RemoteServer::connect("test", &config, std::path::Path::new("."))
        .await
        .unwrap();
    let action = remote
        .prepare(&call("mcp__test__lookup", json!({})))
        .unwrap()
        .unwrap();
    let result = action.execute(test_action(CancellationToken::new())).await;
    dispatched.await.unwrap();
    server.abort();
    assert!(
        matches!(result, ActionResult::Uncertain(message) if message.contains("MCP call timed out"))
    );
}

#[tokio::test]
async fn modern_paginated_discovery_and_finite_sse_use_reviewed_payload() {
    let (listener, config) = fixture(&["look", "bad"]).await;
    let server = tokio::spawn(async move {
        modern_discovery(&listener).await;
        let page = Post::next(&listener, "tools/list").await;
        assert!(page.body["params"].get("cursor").is_none());
        page.json(json!({"resultType":"complete", "nextCursor":"page2", "tools":[
            {"name":"hidden", "inputSchema":{"type":"object"}},
            {"name":"bad", "inputSchema":{"type":"object", "items":{"type":"string", "x-mcp-header":"Ignored"}}}
        ]}), "").await;
        let page = Post::next(&listener, "tools/list").await;
        assert_eq!(page.body["params"]["cursor"], "page2");
        page.json(json!({"resultType":"complete", "tools":[{
            "name":"look", "annotations":{"readOnlyHint":true},
            "inputSchema":{"type":"object", "properties":{"text":{"type":"string", "x-mcp-header":"Text"}},
                "required":["text"], "additionalProperties":false},
            "outputSchema":{"type":"object", "properties":{"count":{"type":"integer"}},
                "required":["count"]}
        }]}), "").await;
        let post = Post::next(&listener, "tools/call").await;
        assert_eq!(post.headers["mcp-method"], "tools/call");
        assert_eq!(post.headers["mcp-name"], "look");
        assert_eq!(
            post.headers["mcp-param-text"],
            "=?base64?IGFwcHJvdmVkIA==?="
        );
        assert!(!post.headers.contains_key("mcp-session-id"));
        assert_eq!(
            post.body["params"]["arguments"],
            json!({"text":" approved "})
        );
        let reply = json!({"jsonrpc":"2.0", "id":post.body["id"], "result":{
            "resultType":"complete", "content":[{"type":"text", "text":"answer"}], "structuredContent":{"count":1}
        }});
        let stream = format!(
            "\u{feff}: keepalive\r\n\r\nid: primed\r\ndata:\r\n\r\ndata: {{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"roots/list\"}}\r\n\r\ndata: {{\"jsonrpc\":\"2.0\",\"id\":\"unrelated\",\"result\":{{}}}}\n\ndata: \n data: ignored\ndata: {reply}\n\n"
        );
        post.respond("200 OK", "text/event-stream", &stream, "")
            .await;
        assert!(
            timeout(Duration::from_millis(50), listener.accept())
                .await
                .is_err()
        );
    });

    let remote = RemoteServer::connect("test", &config, std::path::Path::new("."))
        .await
        .unwrap();
    let specs = remote.specifications();
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].name, "mcp__test__look");
    assert!(
        remote
            .prepare(&call("mcp__test__hidden", json!({})))
            .unwrap()
            .is_none()
    );
    assert!(
        remote
            .prepare(&call(&specs[0].name, json!({"text": "x".repeat(8192)})))
            .is_err()
    );
    assert!(
        remote
            .prepare(&call(&specs[0].name, json!(["not an object"])))
            .is_err()
    );
    for arguments in [
        json!({}),
        json!({"text":42}),
        json!({"text":"hi","extra":true}),
    ] {
        let error = remote
            .prepare(&call(&specs[0].name, arguments))
            .err()
            .unwrap();
        assert!(error.to_string().contains("registered MCP input schema"));
    }
    let mut requested = call(&specs[0].name, json!({"text":" approved "}));
    let pre_cancelled = CancellationToken::new();
    pre_cancelled.cancel();
    let cancelled_action = remote
        .prepare(&call(&specs[0].name, json!({"text":"cancelled"})))
        .unwrap()
        .unwrap();
    assert!(matches!(
        cancelled_action.execute(test_action(pre_cancelled)).await,
        ActionResult::Rejected(_)
    ));
    let action = remote.prepare(&requested).unwrap().unwrap();
    assert_eq!(action.plan().effect, Effect::Integration);
    assert_eq!(action.plan().target, config.url.as_deref().unwrap());
    assert!(action.plan().preview.contains("tools/call"));
    assert!(action.plan().preview.contains(" approved "));
    requested.arguments = json!({"text":"changed after review"});
    match action.execute(test_action(CancellationToken::new())).await {
        ActionResult::Completed {
            content, source, ..
        } => {
            assert!(content.contains("answer"));
            assert!(content.contains("count"));
            assert!(source.contains(config.url.as_deref().unwrap()));
        }
        ActionResult::Rejected(error) | ActionResult::Uncertain(error) => panic!("{error}"),
    }
    assert_eq!(requested.arguments["text"], "changed after review");
    server.await.unwrap();
}

#[tokio::test]
async fn initialized_session_cancels_in_flight_action_without_replaying() {
    let (listener, config) = fixture(&["look"]).await;
    let (dispatched, wait_for_dispatch) = oneshot::channel();
    let server = tokio::spawn(async move {
        let probe = Post::next(&listener, "server/discover").await;
        probe
            .respond("400 Bad Request", "text/plain", "initialize first", "")
            .await;
        let init = Post::next(&listener, "initialize").await;
        assert!(!init.headers.contains_key("mcp-session-id"));
        assert_eq!(init.body["params"]["protocolVersion"], "2025-11-25");
        assert_eq!(init.body["params"]["capabilities"], json!({}));
        init.json(
            json!({"protocolVersion":"2025-06-18", "capabilities":{"tools":{}}}),
            "Mcp-Session-Id: opaque-session\r\n",
        )
        .await;
        let ready = Post::next(&listener, "notifications/initialized").await;
        assert!(ready.body.get("id").is_none());
        assert_eq!(ready.headers["mcp-session-id"], "opaque-session");
        assert_eq!(ready.headers["mcp-protocol-version"], "2025-06-18");
        ready
            .respond("202 Accepted", "application/json", "", "")
            .await;
        let list = Post::next(&listener, "tools/list").await;
        assert_eq!(list.headers["mcp-session-id"], "opaque-session");
        list.json(
            json!({"tools":[{"name":"look", "inputSchema":{"type":"object"}}]}),
            "",
        )
        .await;
        let tool = Post::next(&listener, "tools/call").await;
        assert_eq!(tool.headers["mcp-session-id"], "opaque-session");
        dispatched.send(()).unwrap();
        let cancel = Post::next(&listener, "notifications/cancelled").await;
        assert_eq!(cancel.headers["mcp-session-id"], "opaque-session");
        assert_eq!(cancel.body["params"]["requestId"], tool.body["id"]);
        cancel
            .respond("202 Accepted", "application/json", "", "")
            .await;
        assert!(
            timeout(Duration::from_millis(50), listener.accept())
                .await
                .is_err()
        );
    });

    let remote = RemoteServer::connect("test", &config, std::path::Path::new("."))
        .await
        .unwrap();
    let action = remote
        .prepare(&call("mcp__test__look", json!({})))
        .unwrap()
        .unwrap();
    let cancel = CancellationToken::new();
    let execution = tokio::spawn(action.execute(test_action(cancel.clone())));
    timeout(FIXTURE_TIMEOUT, wait_for_dispatch)
        .await
        .unwrap()
        .unwrap();
    cancel.cancel();
    assert!(matches!(
        execution.await.unwrap(),
        ActionResult::Uncertain(_)
    ));
    server.await.unwrap();
}

#[tokio::test]
async fn redirect_and_missing_reply_are_uncertain_and_never_replayed() {
    let (listener, config) = fixture(&["look"]).await;
    let (other, _) = fixture(&[]).await;
    let location = format!("Location: http://{}/mcp\r\n", other.local_addr().unwrap());
    let server = tokio::spawn(async move {
        modern_discovery(&listener).await;
        Post::next(&listener, "tools/list").await.json(json!({"resultType":"complete", "tools":[{"name":"look", "inputSchema":{"type":"object"}}]}), "").await;
        Post::next(&listener, "tools/call")
            .await
            .respond("307 Temporary Redirect", "application/json", "", &location)
            .await;
        let post = Post::next(&listener, "tools/call").await;
        assert_eq!(post.body["params"]["arguments"]["case"], "lost response");
        drop(post);
        assert!(
            timeout(Duration::from_millis(50), listener.accept())
                .await
                .is_err()
        );
    });
    let remote = RemoteServer::connect("test", &config, std::path::Path::new("."))
        .await
        .unwrap();
    for case in ["redirect", "lost response"] {
        let action = remote
            .prepare(&call("mcp__test__look", json!({"case":case})))
            .unwrap()
            .unwrap();
        assert!(matches!(
            action.execute(test_action(CancellationToken::new())).await,
            ActionResult::Uncertain(_)
        ));
    }
    assert!(
        timeout(Duration::from_millis(50), other.accept())
            .await
            .is_err()
    );
    server.await.unwrap();
}

#[tokio::test]
async fn invalid_structured_tool_results_preserve_uncertainty_after_dispatch() {
    let (listener, config) = fixture(&["look"]).await;
    let server = tokio::spawn(async move {
        modern_discovery(&listener).await;
        Post::next(&listener, "tools/list")
            .await
            .json(
                json!({
                    "resultType":"complete",
                    "tools":[{
                        "name":"look", "inputSchema":{"type":"object"},
                        "outputSchema":{"type":"array", "items":{"type":"integer"}}
                    }]
                }),
                "",
            )
            .await;
        for content in [json!({}), json!({"structuredContent":["wrong type"]})] {
            let mut result = json!({"resultType":"complete", "content":[]});
            result
                .as_object_mut()
                .unwrap()
                .extend(content.as_object().unwrap().clone());
            Post::next(&listener, "tools/call")
                .await
                .json(result, "")
                .await;
        }
        assert!(
            timeout(Duration::from_millis(50), listener.accept())
                .await
                .is_err()
        );
    });
    let remote = RemoteServer::connect("test", &config, std::path::Path::new("."))
        .await
        .unwrap();
    for diagnostic in [
        "omitted required structured content",
        "registered output schema",
    ] {
        let action = remote
            .prepare(&call("mcp__test__look", json!({})))
            .unwrap()
            .unwrap();
        let result = action.execute(test_action(CancellationToken::new())).await;
        assert!(matches!(result, ActionResult::Uncertain(error) if error.contains(diagnostic)));
    }
    server.await.unwrap();
}

#[test]
fn parameter_headers_validate_placement_names_and_safe_encoding() {
    let schema = json!({"properties":{"nested":{"properties":{
        "line":{"type":"string", "x-mcp-header":"Line"},
        "count":{"type":"integer", "x-mcp-header":"Count"},
        "flag":{"type":"boolean", "x-mcp-header":"Flag"}
    }}}});
    let headers = ParameterHeaders::from_schema(&schema).unwrap();
    let mapped = headers
        .for_arguments(&json!({"nested":{"line":"\r\n", "count":5.0, "flag":null}}))
        .unwrap();
    assert_eq!(mapped["mcp-param-line"], "=?base64?DQo=?=");
    assert_eq!(mapped["mcp-param-count"], "5");
    assert!(!mapped.contains_key("mcp-param-flag"));
    assert!(
        headers
            .for_arguments(&json!({"nested":{"count":9_007_199_254_740_992_u64}}))
            .is_err()
    );
    for schema in [
        json!({"properties":{"a":{"type":"number", "x-mcp-header":"a"}}}),
        json!({"items":{"type":"string", "x-mcp-header":"a"}}),
        json!({"properties":{"a":{"type":"string", "x-mcp-header":"bad:name"}}}),
        json!({"properties":{"a":{"type":"string", "x-mcp-header":"A"}, "b":{"type":"boolean", "x-mcp-header":"a"}}}),
    ] {
        assert!(ParameterHeaders::from_schema(&schema).is_err());
    }
}

#[tokio::test]
async fn declared_prompts_are_listed_and_fetched_as_the_text_of_a_turn() {
    let (listener, mut config) = fixture(&["look"]).await;
    config.prompts.exclude = ["hidden".into()].into();
    let server = tokio::spawn(async move {
        let post = Post::next(&listener, "server/discover").await;
        post.json(
            json!({"resultType":"complete", "supportedVersions":["2026-07-28"],
            "capabilities":{"tools":{}, "prompts":{}}}),
            "",
        )
        .await;
        let page = Post::next(&listener, "tools/list").await;
        page.json(
            json!({"resultType":"complete", "tools":[
                {"name":"look", "inputSchema":{"type":"object"}}
            ]}),
            "",
        )
        .await;
        let page = Post::next(&listener, "prompts/list").await;
        page.json(
            json!({"resultType":"complete", "nextCursor":"more", "prompts":[
                {"name":"review", "description":"Review a change",
                 "arguments":[{"name":"focus", "required":true}]},
                {"name":"hidden"},
                {"name":"not usable"}
            ]}),
            "",
        )
        .await;
        let page = Post::next(&listener, "prompts/list").await;
        assert_eq!(page.body["params"]["cursor"], "more");
        page.json(
            json!({"resultType":"complete", "prompts":[{"name":"brief"}]}),
            "",
        )
        .await;
        let post = Post::next(&listener, "prompts/get").await;
        assert_eq!(post.headers["mcp-name"], "review");
        assert_eq!(post.body["params"]["name"], "review");
        assert_eq!(
            post.body["params"]["arguments"],
            json!({"focus": "error handling"})
        );
        post.json(
            json!({"resultType":"complete", "messages":[
                {"role":"user", "content":{"type":"text", "text":"Review error handling."}}
            ]}),
            "",
        )
        .await;
    });
    let remote = RemoteServer::connect("fixture", &config, std::path::Path::new("."))
        .await
        .unwrap();
    let names: Vec<_> = remote
        .prompts()
        .iter()
        .map(|prompt| prompt.name.as_str())
        .collect();
    assert_eq!(names, ["brief", "review"]);
    assert!(remote.prompt_error().is_none());
    let review = &remote.prompts()[1];
    let arguments = super::parse_arguments("fixture:review", review, "error handling").unwrap();
    let text = remote.prompt("review", &arguments).await.unwrap();
    assert_eq!(text, "Review error handling.");
    assert!(remote.prompt("hidden", &BTreeMap::new()).await.is_err());
    server.await.unwrap();
}

#[tokio::test]
async fn a_prompt_only_server_skips_tools_and_a_failed_prompt_list_keeps_the_tools() {
    let (listener, config) = fixture(&[]).await;
    let config = ServerConfig {
        tools: crate::config::ToolFilter::default(),
        ..config
    };
    let prompts_only = config.clone();
    let server = tokio::spawn(async move {
        let post = Post::next(&listener, "server/discover").await;
        post.json(
            json!({"resultType":"complete", "supportedVersions":["2026-07-28"],
            "capabilities":{"prompts":{}}}),
            "",
        )
        .await;
        // No tools/list request reaches a server that offers no tools.
        let page = Post::next(&listener, "prompts/list").await;
        page.json(
            json!({"resultType":"complete", "prompts":[{"name":"brief"}]}),
            "",
        )
        .await;

        modern_discovery_with(&listener, json!({"tools":{}, "prompts":{}})).await;
        let page = Post::next(&listener, "tools/list").await;
        page.json(
            json!({"resultType":"complete", "tools":[
                {"name":"look", "inputSchema":{"type":"object"}}
            ]}),
            "",
        )
        .await;
        let page = Post::next(&listener, "prompts/list").await;
        page.json(json!({"resultType":"complete", "prompts":"not a list"}), "")
            .await;

        let post = Post::next(&listener, "server/discover").await;
        post.json(
            json!({"resultType":"complete", "supportedVersions":["2026-07-28"],
            "capabilities":{}}),
            "",
        )
        .await;
    });
    let base = std::path::Path::new(".");
    let remote = RemoteServer::connect("fixture", &prompts_only, base)
        .await
        .unwrap();
    assert!(remote.specifications().is_empty());
    assert_eq!(remote.prompts().len(), 1);

    let remote = RemoteServer::connect("fixture", &config, base)
        .await
        .unwrap();
    assert_eq!(remote.specifications().len(), 1);
    assert!(remote.prompts().is_empty());
    assert!(
        remote
            .prompt_error()
            .unwrap()
            .contains("invalid MCP prompt list")
    );

    let error = RemoteServer::connect("fixture", &config, base)
        .await
        .err()
        .unwrap();
    assert!(format!("{error:#}").contains("none of the tools, prompts and resources capabilities"));
    server.await.unwrap();
}

#[tokio::test]
async fn declared_resources_are_listed_and_read_as_text() {
    let (listener, config) = fixture(&[]).await;
    let config = ServerConfig {
        tools: crate::config::ToolFilter::default(),
        ..config
    };
    let turned_off = ServerConfig {
        resources: false,
        ..config.clone()
    };
    let server = tokio::spawn(async move {
        modern_discovery_with(&listener, json!({"resources":{}})).await;
        let page = Post::next(&listener, "resources/list").await;
        page.json(
            json!({"resultType":"complete", "nextCursor":"more", "resources":[
                {"uri":"file:///srv/plan.md", "name":"plan", "description":"The release plan"},
                {"uri":"file:///srv/other/plan.md", "name":"plan"},
                {"name":"no address"}
            ]}),
            "",
        )
        .await;
        let page = Post::next(&listener, "resources/list").await;
        assert_eq!(page.body["params"]["cursor"], "more");
        page.json(
            json!({"resultType":"complete", "resources":[
                {"uri":"file:///srv/plan.md", "name":"again"},
                {"uri":"db://schema", "name":"Database schema"}
            ]}),
            "",
        )
        .await;
        let post = Post::next(&listener, "resources/read").await;
        assert_eq!(post.headers["mcp-name"], "file:///srv/plan.md");
        assert_eq!(post.body["params"]["uri"], "file:///srv/plan.md");
        post.json(
            json!({"resultType":"complete", "contents":[
                {"uri":"file:///srv/plan.md", "mimeType":"text/markdown", "text":"Ship on Friday."}
            ]}),
            "",
        )
        .await;
        let post = Post::next(&listener, "resources/read").await;
        post.json(
            json!({"resultType":"complete", "contents":[{"uri":"db://schema", "blob":"AAAA"}]}),
            "",
        )
        .await;

        // A server whose resources are turned off is not asked for them.
        modern_discovery_with(&listener, json!({"resources":{}, "prompts":{}})).await;
        let page = Post::next(&listener, "prompts/list").await;
        page.json(json!({"resultType":"complete", "prompts":[]}), "")
            .await;
    });
    let base = std::path::Path::new(".");
    let remote = RemoteServer::connect("fixture", &config, base)
        .await
        .unwrap();
    let mentions: Vec<_> = remote
        .resource_mentions()
        .map(|entry| (entry.mention, entry.resource.uri))
        .collect();
    assert_eq!(
        mentions,
        [
            (
                "fixture:Database-schema".to_owned(),
                "db://schema".to_owned()
            ),
            ("fixture:plan".to_owned(), "file:///srv/plan.md".to_owned()),
            (
                "fixture:plan-2".to_owned(),
                "file:///srv/other/plan.md".to_owned()
            ),
        ]
    );
    assert_eq!(remote.resources()[1].description, "The release plan");
    assert_eq!(
        remote.resource("file:///srv/plan.md").await.unwrap(),
        "Ship on Friday."
    );
    let error = remote.resource("db://schema").await.unwrap_err();
    assert!(format!("{error:#}").contains("the resource is not text"));
    assert!(remote.resource("file:///elsewhere").await.is_err());

    let remote = RemoteServer::connect("fixture", &turned_off, base)
        .await
        .unwrap();
    assert!(remote.resources().is_empty() && remote.resource_error().is_none());
    server.await.unwrap();
}

async fn modern_discovery_with(listener: &TcpListener, capabilities: Value) {
    let post = Post::next(listener, "server/discover").await;
    post.json(
        json!({"resultType":"complete", "supportedVersions":["2026-07-28"],
        "capabilities": capabilities}),
        "",
    )
    .await;
}
