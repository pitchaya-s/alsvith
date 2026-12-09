//! The `web_search` tool and each search service it can use.

use super::*;

/// A conversation where the model searches once and then answers.
fn search_fixture(search: &str, reply: Value) -> (Fixture, thread::JoinHandle<Vec<Request>>) {
    let (fixture, server) = Fixture::with_replies(vec![
        (
            "text/event-stream",
            chat_call(
                "web_search",
                json!({"query":"alsvith release notes","results":2}),
                true,
            ),
        ),
        ("application/json", reply.to_string()),
        ("text/event-stream", chat_text("Found them.")),
    ]);
    let search_endpoint = fixture.endpoint.replace("/v1", "/search");
    fs::write(
        fixture.root.path().join("config.lua"),
        format!(
            r#"return {{
  providers = {{ fixture = {{
    kind = 'openai_compatible', model = 'fixture-model', tool_mode = 'compatible',
    base_url = '{}', context_window = 16384,
  }} }},
  defaults = {{ policy = 'full-access' }},
  agents = {{ general = {{ budgets = {{ wall_seconds = 15 }} }} }},
  profiles = {{ general = {{ agent = 'general', provider = 'fixture' }} }},
  web_search = {{ endpoint = '{search_endpoint}', {search} }},
}}
"#,
            fixture.endpoint
        ),
    )
    .unwrap();
    (fixture, server)
}

fn search_results() -> Value {
    json!([
        {"title":"Release <b>notes</b>","url":"https://example.com/notes","content":"What&#39;s new"},
        {"title":"Changelog","url":"https://example.com/changes","content":"Every change"},
        {"title":"Third","url":"https://example.com/third","content":"Left out"},
    ])
}

/// Runs the turn and returns the requests the fixture server saw.
fn run_search(fixture: &Fixture, server: thread::JoinHandle<Vec<Request>>) -> Vec<Request> {
    let stdout = successful(
        fixture
            .app()
            .env("ALSVITH_SEARCH_KEY", "search-fixture-key")
            .args(["run", "Find the release notes."])
            .output()
            .unwrap(),
    );
    assert!(stdout.contains("Found them."), "{stdout}");
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 3);
    let tool_result = requests[2].body["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()["content"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(tool_result.contains("1. Release notes"), "{tool_result}");
    assert!(
        tool_result.contains("https://example.com/notes"),
        "{tool_result}"
    );
    assert!(tool_result.contains("What's new"), "{tool_result}");
    assert!(tool_result.contains("2. Changelog"), "{tool_result}");
    assert!(!tool_result.contains("Third"), "{tool_result}");
    assert!(!tool_result.contains("search-fixture-key"), "{tool_result}");
    requests
}

#[test]
fn a_searxng_search_reaches_the_model_as_titles_links_and_snippets() {
    let (fixture, server) = search_fixture(
        "provider = 'searxng'",
        json!({"query":"alsvith release notes","results":search_results()}),
    );
    let requests = run_search(&fixture, server);
    let offered = requests[0].body["tools"].as_array().unwrap();
    assert!(
        offered
            .iter()
            .any(|tool| tool["function"]["name"] == "web_search")
    );
    assert_eq!(
        requests[1].route,
        "/search?q=alsvith+release+notes&format=json"
    );
}

#[test]
fn hosted_search_services_receive_their_key_in_their_own_way() {
    let (fixture, server) = search_fixture(
        "provider = 'brave', credential = 'env:ALSVITH_SEARCH_KEY'",
        json!({"web":{"results":search_results()
            .as_array()
            .unwrap()
            .iter()
            .map(|item| json!({"title":item["title"],"url":item["url"],"description":item["content"]}))
            .collect::<Vec<_>>()}}),
    );
    let requests = run_search(&fixture, server);
    assert_eq!(requests[1].route, "/search?q=alsvith+release+notes&count=2");
    assert!(
        requests[1]
            .headers
            .to_ascii_lowercase()
            .contains("x-subscription-token: search-fixture-key")
    );

    let (fixture, server) = search_fixture(
        "provider = 'tavily', credential = 'env:ALSVITH_SEARCH_KEY'",
        json!({"query":"alsvith release notes","results":search_results()}),
    );
    let requests = run_search(&fixture, server);
    assert_eq!(requests[1].route, "/search");
    assert_eq!(
        requests[1].body,
        json!({"query":"alsvith release notes","max_results":2})
    );
    assert!(
        requests[1]
            .headers
            .to_ascii_lowercase()
            .contains("authorization: bearer search-fixture-key")
    );
}

#[test]
fn without_a_search_service_the_tool_is_listed_but_never_offered() {
    let (fixture, server) = Fixture::new(vec![chat_text("Hello.")]);
    fixture.config("openai_compatible");
    let shown: Value = serde_json::from_str(&successful(
        fixture
            .app()
            .args(["tools", "show", "web_search", "--json"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(shown["permission"], "deny");
    assert_eq!(shown["blocked"], "unconfigured");
    successful(fixture.app().args(["run", "Say hello."]).output().unwrap());
    let request = server.join().unwrap().remove(0);
    let offered = request.body["tools"].as_array().unwrap();
    assert!(
        offered
            .iter()
            .all(|tool| tool["function"]["name"] != "web_search")
    );
}
