use super::*;

#[test]
fn json_defaults_are_independent_of_user_settings() {
    let (fixture, server) = Fixture::new(vec![]);
    fs::write(fixture.root.path().join("config.lua"), "invalid Lua").unwrap();
    let output = successful(
        fixture
            .app()
            .args(["config", "defaults", "--json"])
            .output()
            .unwrap(),
    );
    let defaults: Value = serde_json::from_str(&output).unwrap();
    assert_eq!(defaults["defaults"]["profile"], "general");
    assert_eq!(defaults["ui"]["actions"]["agents"]["action"], "agents.open");
    assert!(!fixture.root.path().join("data").exists());
    assert!(server.join().unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn config_exports_succeed_when_the_reader_closes() {
    use std::{os::fd::OwnedFd, os::unix::net::UnixStream, process::Stdio};

    let (fixture, server) = Fixture::new(vec![]);
    for command in [
        ["defaults", "--json"].as_slice(),
        &["show"],
        &["diff", "--json"],
    ] {
        let (reader, writer) = UnixStream::pair().unwrap();
        drop(reader);
        let result = fixture
            .app()
            .arg("config")
            .args(command)
            .stdout(Stdio::from(OwnedFd::from(writer)))
            .output()
            .unwrap();
        assert!(result.status.success(), "{command:?} failed: {result:?}");
    }
    assert!(server.join().unwrap().is_empty());
}

#[test]
fn candidate_diff_preserves_saved_registrations_and_shows_computed_changes() {
    let (fixture, server) = Fixture::new(vec![]);
    let config = fixture.root.path().join("config.lua");
    let source = r#"
return {
    profiles = { general = { tools = { default = "off", include = { "files_read" } } } },
    ui = { reading_width = 100 },
}
"#;
    fs::write(&config, source).unwrap();
    let registrations = json!({
        "providers": {"local": {
            "kind": "openai_compatible",
            "base_url": fixture.endpoint,
            "context_window": 16384,
            "model": "fixture-model",
        }},
        "profiles": {"general": "local"},
    });
    let sidecar = config.with_extension("connections.json");
    fs::write(&sidecar, registrations.to_string()).unwrap();
    fs::write(
        fixture.root.path().join("width.lua"),
        "return { ui = { reading_width = 8 * 9 } }",
    )
    .unwrap();
    let candidate = fixture.root.path().join("candidate.lua");
    fs::write(
        &candidate,
        r#"
return {
    imports = { "width.lua" },
    profiles = { general = { tools = { default = "off", include = {} } } },
    ui = { keys = { global = { ["ctrl+/"] = "context.open" } } },
}
"#,
    )
    .unwrap();
    let compared = successful(
        fixture
            .app()
            .args(["config", "diff", "--json"])
            .arg(&candidate)
            .output()
            .unwrap(),
    );
    assert_eq!(
        serde_json::from_str::<Value>(&compared).unwrap(),
        json!([
            {"path":"/profiles/general/tools/include", "before":["files_read"], "after":[]},
            {"path":"/ui/keys/global/ctrl+~1", "after":"context.open"},
            {"path":"/ui/reading_width", "before":100, "after":72},
        ])
    );
    assert_eq!(fs::read_to_string(config).unwrap(), source);
    assert_eq!(
        fs::read_to_string(sidecar).unwrap(),
        registrations.to_string()
    );

    fs::write(&candidate, "return { unknown = true }").unwrap();
    let rejected = fixture
        .app()
        .args(["config", "diff"])
        .arg(candidate)
        .output()
        .unwrap();
    assert_eq!(rejected.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("unknown field"));
    assert!(server.join().unwrap().is_empty());
}

#[test]
fn diff_from_defaults_is_empty_for_an_unconfigured_installation() {
    let (fixture, server) = Fixture::new(vec![]);
    let std = successful(
        fixture
            .app()
            .args(["config", "diff", "--json"])
            .output()
            .unwrap(),
    );
    assert_eq!(std.trim(), "[]");
    assert!(!fixture.root.path().join("data").exists());
    assert!(server.join().unwrap().is_empty());
}

#[test]
fn dispatcher_arguments_validate_and_export_independently() {
    let (fixture, server) = Fixture::new(vec![]);
    let config = fixture.root.path().join("config.lua");
    let source = r#"return { ui = {
      actions = {
        agents = { args = alsvith.null },
        team = { action = "agents.open", args = { scope = "profile" }, label = "Profile agents" },
        desk = { action = "tasks.open", args = { placement = "inspector" }, label = "Task desk" },
      },
      keys = { global = {
        ["alt+o"] = { action = "agents.cycle", args = { scope = "outside", direction = "previous" } },
      } },
    } }"#;
    fs::write(&config, source).unwrap();
    let config_command =
        |subcommand: &str| fixture.app().args(["config", subcommand]).output().unwrap();
    let exported = successful(config_command("show"));
    fs::write(&config, &exported).unwrap();
    assert_eq!(successful(config_command("show")), exported);

    for (from, to, expected) in [
        (
            "scope = \"profile\"",
            "direction = \"next\"",
            "UI action \"team\"",
        ),
        (
            "direction = \"previous\"",
            "sort_by = \"name\"",
            "keybinding \"alt+o\"",
        ),
        (
            "direction = \"previous\"",
            "placement = \"inspector\"",
            "keybinding \"alt+o\"",
        ),
    ] {
        fs::write(&config, source.replace(from, to)).unwrap();
        let error = config_command("check");
        assert_eq!(error.status.code(), Some(2));
        let message = String::from_utf8_lossy(&error.stderr);
        assert!(
            message.contains(expected) && message.contains("does not accept"),
            "{message}"
        );
    }
    assert!(server.join().unwrap().is_empty());
}

#[test]
fn review_decisions_are_scoped_to_review_keypresses() {
    let (fixture, server) = Fixture::new(vec![]);
    let config = fixture.root.path().join("config.lua");
    for (mapping, expected) in [
        (
            r#"review = { wheeldown = "review.approve" }"#,
            "requires a keypress",
        ),
        (
            r#"detail = { f6 = "review.decline" }"#,
            "ui.keys.detail points to an unavailable action",
        ),
        (
            r#"global = { f6 = "review.approve" }"#,
            "points to an unavailable action",
        ),
        (
            r#"review = { f6 = "panel.focus" }"#,
            "ui.keys.review points to an unavailable action",
        ),
        (
            r#"question = { wheeldown = "question.accept" }"#,
            "requires a keypress",
        ),
        (
            r#"question = { f6 = "review.approve" }"#,
            "ui.keys.question points to an unavailable action",
        ),
        (
            r#"review = { f6 = { action = "view.scroll", args = { sort_by = "name" } } }"#,
            "keybinding \"f6\" in ui.keys.review",
        ),
    ] {
        fs::write(
            &config,
            format!("return {{ ui = {{ keys = {{ {mapping} }} }} }}"),
        )
        .unwrap();
        let error = fixture.app().args(["config", "check"]).output().unwrap();
        assert_eq!(error.status.code(), Some(2));
        let message = String::from_utf8_lossy(&error.stderr);
        assert!(message.contains(expected), "{message}");
    }
    assert!(server.join().unwrap().is_empty());
}

#[test]
fn named_grids_export_and_reject_invalid_placement_or_fallbacks() {
    let (fixture, server) = Fixture::new(vec![]);
    let config = fixture.root.path().join("config.lua");
    let source = r#"
local desk = {
  columns = { 24, { fill = 3, min = 18 } },
  rows = { "content", "fill" },
  panels = {
    composer = { row = 1, column = 2 },
    transcript = { row = 2, column = 2 },
    caption = { row = 1, column = 1, components = { "title" } },
  },
  fallback = "compact",
}
return { ui = { layout = "desk", layouts = { desk = desk } } }
"#;
    let run = |subcommand: &str| fixture.app().args(["config", subcommand]).output().unwrap();
    fs::write(&config, source).unwrap();
    successful(run("check"));
    let exported = successful(run("show"));
    fs::write(&config, &exported).unwrap();
    assert_eq!(successful(run("show")), exported);

    for (from, to, expected) in [
        (
            "composer = { row = 1",
            "composer = { row = 2",
            "panels \"composer\" and \"transcript\" overlap",
        ),
        (
            "transcript = { row = 2",
            "transcript = { row = 3",
            "extends beyond the grid",
        ),
        (
            "transcript = { row = 2",
            "transcript = { row = 1",
            "needs fixed or flexible rows",
        ),
        (
            "components = { \"title\" }",
            "components = { \"missing\" }",
            "unknown component",
        ),
        (
            "fallback = \"compact\"",
            "fallback = \"missing\"",
            "unknown fallback layout",
        ),
        (
            "fallback = \"compact\"",
            "fallback = \"desk\"",
            "fallback cycle",
        ),
    ] {
        fs::write(&config, source.replace(from, to)).unwrap();
        let rejected = run("check");
        assert_eq!(rejected.status.code(), Some(2));
        let detail = String::from_utf8_lossy(&rejected.stderr);
        assert!(
            detail.contains("ui.layouts.desk") && detail.contains(expected),
            "{detail}"
        );
    }
    assert!(server.join().unwrap().is_empty());
}

#[test]
fn inherited_agents_and_profiles_drive_runtime_and_trace_the_original_file() {
    let (fixture, server) = Fixture::new(vec![chat_text("Agenda drafted.")]);
    let config = fixture.config("openai_compatible");
    let profiles = fixture.root.path().join("roles");
    fs::create_dir(&profiles).unwrap();
    fs::write(
        profiles.join("guidance.md"),
        "Use the Tuesday reading schedule.",
    )
    .unwrap();
    fs::write(
        profiles.join("planning.lua"),
        r#"return {
  policies = { planner = { process = 'deny' } },
  agents = {
    planner = {
      instructions = 'Prepare concise planning notes.',
      system_prompt_file = 'guidance.md',
      budgets = { steps = 5, wall_seconds = 10 },
    },
  },
  profiles = {
    planner = {
      agent = 'planner',
      provider = 'fixture',
      tools = { default = "off", include = { 'files_read', 'files_list' } },
      policy = 'planner',
    },
  },
}"#,
    )
    .unwrap();
    let source = fs::read_to_string(&config).unwrap().replace(
        "return settings",
        r#"
settings.imports = { 'roles/planning.lua' }
settings.policies = { reader = { extends = 'planner', workspace_read = 'ask' } }
settings.agents.intermediate = { extends = 'planner', budgets = { model_retries = 0 } }
settings.agents.reader = { extends = 'intermediate' }
settings.agents.quiet = { extends = 'planner', system_prompt_file = alsvith.null }
settings.profiles.reader = { extends = 'planner', agent = 'reader', tools = { default = "off", include = { 'files_read' } } }
settings.profiles.quiet = {
  extends = 'planner',
  agent = 'quiet',
  tools = { default = "off", include = {} },
}
return settings
"#,
    );
    fs::write(&config, &source).unwrap();
    let explain = |field| {
        successful(
            fixture
                .app()
                .args(["config", "explain", field])
                .output()
                .unwrap(),
        )
    };
    let budget = explain("agents.reader.budgets.steps");
    assert!(budget.starts_with("5\n") && budget.contains("roles/planning.lua"));
    let tools = explain("profiles.reader.tools.include");
    assert!(tools.contains("files_read") && !tools.contains("files_list"));
    assert!(tools.contains("config.lua") && !tools.contains("roles/planning.lua"));
    let path = explain("agents.reader.system_prompt_file");
    assert!(path.contains("roles/guidance.md") && path.contains("roles/planning.lua"));
    assert!(explain("agents.quiet.system_prompt_file").starts_with("alsvith.null\n"));
    assert!(!explain("profiles.quiet.tools").contains("files_read"));
    let policy = explain("policies.reader.process");
    assert!(policy.starts_with("\"deny\"\n") && policy.contains("roles/planning.lua"));

    assert!(
        successful(
            fixture
                .app()
                .args(["--profile", "reader", "--workspace"])
                .arg(fixture.workspace())
                .args(["run", "Prepare the agenda."])
                .output()
                .unwrap()
        )
        .contains("Agenda drafted.")
    );
    let request = &server.join().unwrap()[0].body;
    let instructions = request["messages"][0]["content"].as_str().unwrap();
    assert!(instructions.contains("Prepare concise planning notes."));
    assert!(instructions.contains("Use the Tuesday reading schedule."));
    let offered = request["tools"].as_array().unwrap();
    assert_eq!(offered.len(), 1);
    assert_eq!(offered[0]["function"]["name"], "files_read");
    assert_eq!(fs::read_to_string(&config).unwrap(), source);

    let effective = successful(fixture.app().args(["config", "show"]).output().unwrap());
    assert!(!effective.contains("extends ="));
    fs::write(config, effective).unwrap();
    successful(
        fixture
            .app()
            .args(["--profile", "reader", "config", "check"])
            .output()
            .unwrap(),
    );
}

#[test]
fn invalid_profile_ancestry_is_rejected_during_configuration_check() {
    let (fixture, server) = Fixture::new(Vec::new());
    let path = fixture.root.path().join("config.lua");
    for (source, detail) in [
        (
            "return { profiles = { first = { extends = 'second' }, second = { extends = 'first' } } }",
            "first → second → first",
        ),
        (
            "return { profiles = { first = { extends = 'missing' } } }",
            "extends unknown profile",
        ),
        (
            "return { agents = { first = { extends = 'second' }, second = { extends = 'first' } } }",
            "agent inheritance cycle",
        ),
        (
            "return { profiles = { first = { agent = 'missing' } } }",
            "profile \"first\" references unknown agent",
        ),
    ] {
        fs::write(&path, source).unwrap();
        let output = fixture.app().args(["config", "check"]).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stderr).contains(detail));
    }
    assert!(server.join().unwrap().is_empty());
}

#[test]
fn fallback_lists_name_other_known_connections_within_limits() {
    let (fixture, server) = Fixture::new(Vec::new());
    let config = fixture.config("openai_compatible");
    let base = fs::read_to_string(&config).unwrap();
    let with = |lines: &str| base.replace("return settings", &format!("{lines}\nreturn settings"));
    let spare = "settings.providers.spare = { kind = 'openai_compatible', base_url = 'http://127.0.0.1:9/v1', model = 'spare', context_window = 8192, tool_mode = 'compatible' }";
    fs::write(
        &config,
        with(&format!(
            "{spare}\nsettings.providers.fixture.fallback = {{ 'spare' }}\nsettings.providers.fixture.fallback_cooldown_seconds = 30"
        )),
    )
    .unwrap();
    successful(fixture.app().args(["config", "check"]).output().unwrap());
    for (lines, detail) in [
        (
            "settings.providers.fixture.fallback = { 'fixture' }".to_owned(),
            "names itself as a fallback",
        ),
        (
            "settings.providers.fixture.fallback = { 'missing' }".to_owned(),
            "falls back to unknown provider \"missing\"",
        ),
        (
            format!("{spare}\nsettings.providers.fixture.fallback = {{ 'spare', 'spare' }}"),
            "names a connection more than once",
        ),
        (
            format!(
                "{}\nsettings.providers.fixture.fallback = {{ 'spare' }}",
                spare.replace(", tool_mode = 'compatible'", "")
            ),
            "calls tools, and its fallback \"spare\" cannot",
        ),
        (
            format!(
                "{spare}\nsettings.providers.fixture.fallback = {{ 'spare' }}\nsettings.providers.fixture.fallback_cooldown_seconds = 0"
            ),
            "fallback_cooldown_seconds must be between 1 and 86400",
        ),
    ] {
        fs::write(&config, with(&lines)).unwrap();
        let output = fixture.app().args(["config", "check"]).output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{stderr}");
        assert!(stderr.contains(detail), "{stderr}");
    }
    assert!(server.join().unwrap().is_empty());
}

#[test]
fn a_connection_sends_its_headers_and_query_and_hides_their_secrets() {
    let reply = sse(&[
        json!({"choices":[{"delta":{"content":"The key is gateway-se"},"finish_reason":null}]}),
        json!({"choices":[{"delta":{"content":"cret-value."},"finish_reason":null}]}),
        json!({"choices":[{"delta":{},"finish_reason":"stop"}]}),
    ]) + "data: [DONE]\n\n";
    let (fixture, server) = Fixture::new(vec![reply]);
    let config = fixture.config("openai_compatible");
    let settings = fs::read_to_string(&config).unwrap().replace(
        "return settings",
        r#"settings.providers.fixture.headers = { ["X-Team"] = "research" }
settings.providers.fixture.header_credentials = { ["X-Gateway-Key"] = "env:ALSVITH_GATEWAY_KEY" }
settings.providers.fixture.query = { ["api-version"] = "2025-01-01", note = "a b" }
settings.providers.fixture.body = { chat_template_kwargs = { enable_thinking = false }, top_k = 20 }
return settings"#,
    );
    fs::write(&config, settings).unwrap();
    let stdout = successful(
        fixture
            .app()
            .env("ALSVITH_GATEWAY_KEY", "gateway-secret-value")
            .args(["run", "--json", "Which key?"])
            .output()
            .unwrap(),
    );
    assert!(!stdout.contains("gateway-secret-value"), "{stdout}");
    assert!(stdout.contains("The key is [redacted]."), "{stdout}");
    let request = server.join().unwrap().remove(0);
    assert_eq!(
        request.route,
        "/v1/chat/completions?api-version=2025-01-01&note=a+b"
    );
    assert!(request.headers.contains("x-team: research\r\n"));
    assert!(
        request
            .headers
            .contains("x-gateway-key: gateway-secret-value\r\n")
    );
    assert_eq!(
        request.body["chat_template_kwargs"],
        json!({"enable_thinking": false})
    );
    assert_eq!(request.body["top_k"], 20);
    assert_eq!(request.body["messages"][1]["content"], "Which key?");

    let output = fixture.app().args(["run", "Which key?"]).output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(
        stderr.contains("configured connection header credential is unavailable"),
        "{stderr}"
    );
}

#[test]
fn connection_headers_and_query_leave_the_requests_own_fields_alone() {
    let (fixture, server) = Fixture::new(Vec::new());
    let config = fixture.config("anthropic");
    let base = fs::read_to_string(&config).unwrap();
    let with = |lines: &str| base.replace("return settings", &format!("{lines}\nreturn settings"));
    fs::write(
        &config,
        with(r#"settings.providers.fixture.headers = { ["anthropic-beta"] = "fixture" }"#),
    )
    .unwrap();
    successful(fixture.app().args(["config", "check"]).output().unwrap());
    for (lines, detail) in [
        (
            r#"settings.providers.fixture.headers = { ["X-Api-Key"] = "other" }"#,
            "conflicting connection header x-api-key",
        ),
        (
            r#"settings.providers.fixture.header_credentials = { ["Anthropic-Version"] = "env:OTHER" }"#,
            "conflicting connection header anthropic-version",
        ),
        (
            r#"settings.providers.fixture.headers = { Host = "example.com" }"#,
            "connection header host is reserved",
        ),
        (
            r#"settings.providers.fixture.header_credentials = { ["X-Key"] = "plain-secret" }"#,
            "credentials must be env:NAME or keyring:NAME references",
        ),
        (
            r#"settings.providers.fixture.query = { ["bad name"] = "1" }"#,
            "query parameter names need 1 to 64 letters",
        ),
        (
            r#"settings.providers.fixture.query = { version = "two\nlines" }"#,
            "query parameter version needs a value of up to 1024 bytes on one line",
        ),
        (
            r#"settings.providers.fixture.body = { max_tokens = 64 }"#,
            "body field max_tokens would replace a value that Alsvith sets",
        ),
    ] {
        fs::write(&config, with(lines)).unwrap();
        let output = fixture.app().args(["config", "check"]).output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{stderr}");
        assert!(stderr.contains(detail), "{stderr}");
    }
    assert!(server.join().unwrap().is_empty());
}

#[test]
fn provider_sampling_reaches_the_request_and_survives_export() {
    let (fixture, server) = Fixture::new(vec![chat_text("Steady.")]);
    let config = fixture.config("openai_compatible");
    let sampled = fs::read_to_string(&config).unwrap().replace(
        "return settings",
        "settings.providers.fixture.sampling = { temperature = 0.2, top_p = 1, seed = 7 }\nreturn settings",
    );
    fs::write(&config, &sampled).unwrap();

    successful(fixture.app().args(["config", "check"]).output().unwrap());
    let shown = successful(fixture.app().args(["config", "show"]).output().unwrap());
    assert!(shown.contains(r#"["temperature"] = 0.2"#), "{shown}");
    let exported = fixture.root.path().join("exported.lua");
    fs::write(&exported, &shown).unwrap();
    let differences = successful(
        fixture
            .app()
            .args(["config", "diff", "--json"])
            .arg(&exported)
            .output()
            .unwrap(),
    );
    assert_eq!(differences.trim(), "[]", "the export changes settings");

    successful(
        fixture
            .app()
            .args(["run", "Answer briefly."])
            .output()
            .unwrap(),
    );
    let request = server.join().unwrap().remove(0);
    assert_eq!(request.body["temperature"], json!(0.2));
    assert_eq!(request.body["top_p"], 1);
    assert_eq!(request.body["seed"], 7);
    assert!(request.body.get("top_k").is_none());

    fs::write(
        &config,
        sampled.replace("temperature = 0.2", "temperature = 2.5"),
    )
    .unwrap();
    let rejected = fixture.app().args(["config", "check"]).output().unwrap();
    assert!(!rejected.status.success());
    assert!(
        String::from_utf8_lossy(&rejected.stderr)
            .contains("sampling.temperature must be between 0 and 2"),
        "{}",
        String::from_utf8_lossy(&rejected.stderr)
    );
}

#[test]
fn user_configuration_reads_the_environment_and_project_files_cannot() {
    let (fixture, server) = Fixture::new(vec![chat_text("Configured.")]);
    let config = fixture.config("openai_compatible");
    let literal = format!("base_url = '{}'", fixture.endpoint);
    let source = fs::read_to_string(&config).unwrap();
    assert!(source.contains(&literal));
    fs::write(
        &config,
        source.replace(
            &literal,
            "base_url = alsvith.env('ALSVITH_TEST_ENDPOINT', 'http://127.0.0.1:9/v1')",
        ),
    )
    .unwrap();

    successful(
        fixture
            .app()
            .env("ALSVITH_TEST_ENDPOINT", &fixture.endpoint)
            .args(["run", "Answer briefly."])
            .output()
            .unwrap(),
    );
    assert_eq!(server.join().unwrap().len(), 1);
    let explain = |endpoint: Option<&str>| {
        let mut command = fixture.app();
        match endpoint {
            Some(endpoint) => command.env("ALSVITH_TEST_ENDPOINT", endpoint),
            None => command.env_remove("ALSVITH_TEST_ENDPOINT"),
        };
        successful(
            command
                .args(["config", "explain", "providers.fixture.base_url"])
                .output()
                .unwrap(),
        )
    };
    assert!(explain(None).contains("http://127.0.0.1:9/v1"));
    assert!(explain(Some("http://127.0.0.1:8/v1")).contains("http://127.0.0.1:8/v1"));

    let root = fixture.workspace();
    fs::create_dir(root.join(".alsvith")).unwrap();
    fs::write(
        root.join(".alsvith/config.lua"),
        "return { workspace = { instructions = { alsvith.env('HOME') } } }",
    )
    .unwrap();
    let project = fixture
        .app()
        .arg("--workspace")
        .arg(&root)
        .args(["--trust-project", "tools", "list"])
        .output()
        .unwrap();
    assert!(!project.status.success());
    let message = String::from_utf8_lossy(&project.stderr).into_owned();
    assert!(
        message.contains("admitted project configuration") && message.contains("env"),
        "{message}"
    );
    assert!(!message.contains(env!("HOME")), "{message}");

    fs::write(
        &config,
        "return { ui = { reading_width = alsvith.env('NOT A NAME') } }",
    )
    .unwrap();
    let invalid = fixture.app().args(["config", "check"]).output().unwrap();
    assert!(!invalid.status.success());
    assert!(
        String::from_utf8_lossy(&invalid.stderr).contains("invalid environment variable name"),
        "{}",
        String::from_utf8_lossy(&invalid.stderr)
    );
}

#[cfg(unix)]
mod edit {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    /// Install a script that stands in for the user's editor. `$1` is the draft.
    fn editor(fixture: &Fixture, name: &str, script: &str) -> PathBuf {
        let path = fixture.root.path().join(name);
        fs::write(&path, format!("#!/bin/sh\nset -eu\n{script}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    fn edit(fixture: &Fixture, editor: &Path, arguments: &[&str]) -> Output {
        fixture
            .app()
            .env("EDITOR", editor)
            .env_remove("VISUAL")
            .args(["config", "edit"])
            .args(arguments)
            .output()
            .unwrap()
    }

    fn kept_draft(output: &Output) -> PathBuf {
        let message = String::from_utf8_lossy(&output.stderr).into_owned();
        assert_eq!(output.status.code(), Some(2), "{message}");
        assert!(
            message.contains("The configuration was not changed"),
            "{message}"
        );
        PathBuf::from(
            message
                .lines()
                .find_map(|line| line.strip_prefix("Reopen it with: alsvth config edit --from "))
                .unwrap_or_else(|| panic!("no kept draft in {message}")),
        )
    }

    #[test]
    fn a_valid_edit_replaces_the_file_and_an_invalid_one_is_kept_for_another_try() {
        let (fixture, server) = Fixture::new(Vec::new());
        server.join().unwrap();
        let config = fixture.config("openai_compatible");
        fs::set_permissions(&config, fs::Permissions::from_mode(0o640)).unwrap();
        let original = fs::read_to_string(&config).unwrap();

        let unchanged = editor(&fixture, "unchanged", "grep -q fixture-model \"$1\"");
        let output = successful(edit(&fixture, &unchanged, &[]));
        assert!(output.starts_with("No changes to "), "{output}");
        assert_eq!(fs::read_to_string(&config).unwrap(), original);

        let widen = editor(
            &fixture,
            "widen",
            "sed 's/^return settings$/settings.ui = { reading_width = 72 }\\nreturn settings/' \"$1\" > \"$1.next\"\nmv \"$1.next\" \"$1\"",
        );
        let output = successful(edit(&fixture, &widen, &[]));
        assert!(output.starts_with("Saved "), "{output}");
        assert!(
            output.contains("Configuration valid · profile general"),
            "{output}"
        );
        let widened = fs::read_to_string(&config).unwrap();
        assert!(widened.contains("reading_width = 72"), "{widened}");
        assert_eq!(
            fs::metadata(&config).unwrap().permissions().mode() & 0o777,
            0o640,
            "the file keeps its permissions"
        );
        let explained = successful(
            fixture
                .app()
                .args(["config", "explain", "ui.reading_width"])
                .output()
                .unwrap(),
        );
        assert!(explained.starts_with("72\n"), "{explained}");

        let mistype = editor(
            &fixture,
            "mistype",
            "sed 's/reading_width = 72/reading_width = \"wide\"/' \"$1\" > \"$1.next\"\nmv \"$1.next\" \"$1\"",
        );
        let rejected = edit(&fixture, &mistype, &[]);
        let draft = kept_draft(&rejected);
        assert!(
            String::from_utf8_lossy(&rejected.stderr).contains("invalid type: string \"wide\""),
            "{rejected:?}"
        );
        assert_eq!(fs::read_to_string(&config).unwrap(), widened);
        assert!(
            fs::read_to_string(&draft)
                .unwrap()
                .contains("reading_width = \"wide\"")
        );
        assert_eq!(
            fs::metadata(&draft).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let correct = editor(
            &fixture,
            "correct",
            "grep -q wide \"$1\"\nsed 's/reading_width = \"wide\"/reading_width = 96/' \"$1\" > \"$1.next\"\nmv \"$1.next\" \"$1\"",
        );
        successful(edit(
            &fixture,
            &correct,
            &["--from", draft.to_str().unwrap()],
        ));
        fs::remove_file(draft).unwrap();
        assert!(
            fs::read_to_string(&config)
                .unwrap()
                .contains("reading_width = 96")
        );

        let syntax = editor(&fixture, "syntax", "printf 'return {\\n' > \"$1\"");
        let broken = edit(&fixture, &syntax, &[]);
        fs::remove_file(kept_draft(&broken)).unwrap();
        let failing = editor(
            &fixture,
            "failing",
            "printf 'return {}\\n' > \"$1\"\nexit 3",
        );
        let failed = edit(&fixture, &failing, &[]);
        assert_eq!(failed.status.code(), Some(2));
        let message = String::from_utf8_lossy(&failed.stderr).into_owned();
        assert!(message.contains("External editor exited"), "{message}");
        let recovery = message
            .split("Editor draft recovery directory is \"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .unwrap_or_else(|| panic!("no recovery directory in {message}"));
        fs::remove_dir_all(recovery).unwrap();
        assert!(
            fs::read_to_string(&config)
                .unwrap()
                .contains("reading_width = 96")
        );
    }

    #[test]
    fn an_edit_follows_symlinks_creates_missing_files_and_respects_other_writers() {
        let (fixture, server) = Fixture::new(Vec::new());
        server.join().unwrap();
        let config = fixture.root.path().join("config.lua");
        let widen = editor(
            &fixture,
            "widen",
            "printf 'return { ui = { reading_width = 72 } }\\n' > \"$1\"",
        );

        let output = successful(edit(&fixture, &widen, &[]));
        assert!(output.starts_with("Saved "), "{output}");
        assert_eq!(
            fs::read_to_string(&config).unwrap(),
            "return { ui = { reading_width = 72 } }\n"
        );
        assert_eq!(
            fs::metadata(&config).unwrap().permissions().mode() & 0o777,
            0o600,
            "a new configuration is private"
        );

        let dotfiles = fixture.root.path().join("dotfiles");
        fs::create_dir(&dotfiles).unwrap();
        fs::write(
            dotfiles.join("colors.lua"),
            "return { ui = { reading_width = 64 } }\n",
        )
        .unwrap();
        fs::rename(&config, dotfiles.join("alsvith.lua")).unwrap();
        std::os::unix::fs::symlink(dotfiles.join("alsvith.lua"), &config).unwrap();
        let import = editor(
            &fixture,
            "import",
            "printf 'return { imports = { \"colors.lua\" } }\\n' > \"$1\"",
        );
        successful(edit(&fixture, &import, &[]));
        assert!(
            fs::symlink_metadata(&config)
                .unwrap()
                .file_type()
                .is_symlink(),
            "the link stays in place"
        );
        assert_eq!(
            fs::read_to_string(dotfiles.join("alsvith.lua")).unwrap(),
            "return { imports = { \"colors.lua\" } }\n"
        );
        let explained = successful(
            fixture
                .app()
                .args(["config", "explain", "ui.reading_width"])
                .output()
                .unwrap(),
        );
        assert!(explained.starts_with("64\n"), "{explained}");
        let missing = editor(
            &fixture,
            "missing",
            "printf 'return { imports = { \"absent.lua\" } }\\n' > \"$1\"",
        );
        fs::remove_file(kept_draft(&edit(&fixture, &missing, &[]))).unwrap();

        let racing = editor(
            &fixture,
            "racing",
            &format!(
                "printf 'return {{ ui = {{ reading_width = 80 }} }}\\n' > \"$1\"\nprintf 'return {{ ui = {{ reading_width = 100 }} }}\\n' > '{}'",
                dotfiles.join("alsvith.lua").display()
            ),
        );
        let raced = edit(&fixture, &racing, &[]);
        assert!(
            String::from_utf8_lossy(&raced.stderr).contains("changed while it was being edited"),
            "{raced:?}"
        );
        fs::remove_file(kept_draft(&raced)).unwrap();
        assert_eq!(
            fs::read_to_string(dotfiles.join("alsvith.lua")).unwrap(),
            "return { ui = { reading_width = 100 } }\n",
            "the other writer's version survives"
        );
    }
}
