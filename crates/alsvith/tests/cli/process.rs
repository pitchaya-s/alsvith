//! Commands that run in the workspace folder itself under a policy that selects it.

use super::*;

/// Run scripted `process_run` calls under `policy` and return each call's receipt.
fn run_commands(
    fixture: &Fixture,
    server: thread::JoinHandle<Vec<Request>>,
    settings: &str,
    calls: usize,
) -> Option<(Vec<Value>, Vec<Request>)> {
    fs::write(
        fixture.root.path().join("config.lua"),
        format!(
            r#"return {{
  providers = {{ fixture = {{
    kind = 'openai_compatible', model = 'fixture-model', tool_mode = 'compatible',
    base_url = '{}', context_window = 65536,
  }} }},
  agents = {{ general = {{ budgets = {{ wall_seconds = 40, steps = 16 }} }} }},
  profiles = {{ general = {{ agent = 'general', provider = 'fixture', policy = 'build' }} }},
  {settings}
}}
"#,
            fixture.endpoint
        ),
    )
    .unwrap();
    let doctor = successful(fixture.app().arg("doctor").output().unwrap());
    if !doctor.contains("Contained process execution: available") {
        eprintln!("skipped: this host cannot contain processes");
        return None;
    }
    let output = fixture
        .app()
        .arg("--workspace")
        .arg(fixture.workspace())
        .args(["run", "--json", "Build the project."])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let journal = events(&output.stdout);
    let receipts = (0..calls)
        .map(|index| {
            journal
                .iter()
                .find(|event| {
                    event["event"] == "tool_finished"
                        && event["result"]["call_id"] == format!("call-{index}")
                })
                .unwrap_or_else(|| panic!("missing receipt for call {index}"))["result"]
                .clone()
        })
        .collect();
    Some((receipts, server.join().unwrap()))
}

fn script(commands: &[Value]) -> Vec<String> {
    commands
        .iter()
        .enumerate()
        .map(|(index, arguments)| {
            chat_call("process_run", arguments.clone(), true)
                .replace("call_demo", &format!("call-{index}"))
        })
        .chain([chat_text("Finished.")])
        .collect()
}

fn shell(command: &str) -> Value {
    json!({"argv":["sh", "-c", command]})
}

const WORKSPACE_POLICY: &str =
    "policies = { build = { process = 'allow', process_mode = 'workspace' } },";

#[test]
fn a_workspace_command_changes_real_files_and_stays_inside_its_limits() {
    let commands = [
        shell("printf built > out.txt && cat out.txt && pwd"),
        json!({"argv":["sh", "-c", "cat ../notes.md && ./tool.sh"], "cwd":"scripts"}),
        shell("echo x > .git/hooks/pre-commit; cat .git/HEAD"),
        shell("cat secrets/key.txt; ls -A secrets | wc -l; cat .env"),
        shell("ls -A \"$HOME\" | wc -l; echo \"$GREETING $PATH\"; ls /root /home 2>&1 | wc -l"),
        shell(
            "cat /etc/hostname > /dev/null; getent hosts example.com || echo offline; touch /usr/x 2>&1 | wc -l",
        ),
        shell("yes line | head -c 5000; echo; echo the-end"),
        shell("echo started; sleep 30"),
        json!({"argv":["sh", "-c", "true"], "scratch":true}),
        json!({"argv":["../outside.sh"]}),
        json!({"argv":["sh", "-c", "true"], "cwd":"../"}),
        json!({"argv":["no-such-program-anywhere"]}),
    ];
    let (fixture, server) = Fixture::new(script(&commands));
    let root = fixture.workspace();
    for folder in ["scripts", ".git/hooks", "secrets"] {
        fs::create_dir_all(root.join(folder)).unwrap();
    }
    fs::write(root.join("notes.md"), "Ship on Friday.\n").unwrap();
    fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::write(root.join("secrets/key.txt"), "hunter2\n").unwrap();
    fs::write(root.join(".env"), "TOKEN=hunter3\n").unwrap();
    fs::write(
        root.join("scripts/tool.sh"),
        "#!/bin/sh\necho tool ran in $(basename $(pwd))\n",
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            root.join("scripts/tool.sh"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }
    fs::write(
        fixture.root.path().join("outside.sh"),
        "#!/bin/sh\necho escaped\n",
    )
    .unwrap();
    let settings = format!(
        "{WORKSPACE_POLICY}\n  execution = {{ process = {{ timeout_seconds = 2, output_bytes = 1024, hide = {{ 'secrets', '.env' }}, env = {{ GREETING = 'hello' }} }} }},"
    );
    let Some((receipts, requests)) = run_commands(&fixture, server, &settings, commands.len())
    else {
        return;
    };
    let content = |index: usize| receipts[index]["content"].as_str().unwrap().to_owned();
    let canonical = root.canonicalize().unwrap();

    assert_eq!(receipts[0]["status"], "completed", "{}", content(0));
    assert!(
        content(0).contains(&format!("built{}\n", canonical.display())),
        "{}",
        content(0)
    );
    assert_eq!(fs::read_to_string(root.join("out.txt")).unwrap(), "built");

    assert_eq!(receipts[1]["status"], "completed", "{}", content(1));
    assert!(
        content(1).contains("Ship on Friday.\ntool ran in scripts\n"),
        "{}",
        content(1)
    );

    assert!(
        content(2).contains("ref: refs/heads/main"),
        "{}",
        content(2)
    );
    assert!(
        content(2).contains("Read-only file system"),
        "{}",
        content(2)
    );
    assert!(!root.join(".git/hooks/pre-commit").exists());

    assert!(!content(3).contains("hunter"), "{}", content(3));
    assert!(content(3).contains("stdout:\n0\n"), "{}", content(3));
    assert_eq!(
        fs::read_to_string(root.join("secrets/key.txt")).unwrap(),
        "hunter2\n"
    );

    let lines: Vec<String> = content(4).lines().map(str::to_owned).collect();
    assert_eq!(
        lines[2],
        "0",
        "the home folder starts empty: {}",
        content(4)
    );
    assert_eq!(
        lines[3],
        "hello /usr/local/bin:/usr/bin:/bin",
        "{}",
        content(4)
    );

    assert!(content(5).contains("offline"), "{}", content(5));
    assert!(
        content(5).contains("stdout:\noffline\n1\n"),
        "{}",
        content(5)
    );

    assert!(content(6).contains("bytes omitted]"), "{}", content(6));
    assert!(content(6).contains("the-end\n"), "{}", content(6));
    assert!(content(6).len() < 1500, "{}", content(6).len());

    assert_eq!(receipts[7]["status"], "failed", "{}", content(7));
    assert!(
        content(7).contains("stopped after the 2 second limit"),
        "{}",
        content(7)
    );
    assert!(content(7).contains("stdout:\nstarted\n"), "{}", content(7));

    for (index, expected) in [
        (8, "scratch applies when commands run on a copy"),
        (9, "is not a program inside the workspace"),
        (10, "is not a workspace folder"),
        (11, "Add its folder to execution.process.path"),
    ] {
        assert_ne!(receipts[index]["status"], "completed", "{}", content(index));
        assert!(
            content(index).contains(expected),
            "{index}: {}",
            content(index)
        );
    }

    let offered = requests[0].body["tools"].as_array().unwrap();
    let process = offered
        .iter()
        .find(|tool| tool["function"]["name"] == "process_run")
        .unwrap();
    let description = process["function"]["description"].as_str().unwrap();
    assert!(
        description.contains("Files it changes stay changed")
            && description.contains("Network is unavailable")
    );
    assert!(process["function"]["parameters"]["properties"]["cwd"].is_object());
    assert!(process["function"]["parameters"]["properties"]["scratch"].is_null());
}

#[test]
fn the_default_policy_still_runs_commands_on_a_copy() {
    let commands = [
        shell("cat notes.md; echo changed > notes.md"),
        json!({"argv":["sh", "-c", "echo changed > notes.md; cat notes.md"], "scratch":true}),
        json!({"argv":["sh", "-c", "true"], "cwd":"."}),
    ];
    let (fixture, server) = Fixture::new(script(&commands));
    let root = fixture.workspace();
    fs::write(root.join("notes.md"), "Ship on Friday.\n").unwrap();
    let settings = "policies = { build = { process = 'allow' } },";
    let Some((receipts, requests)) = run_commands(&fixture, server, settings, commands.len())
    else {
        return;
    };
    let content = |index: usize| receipts[index]["content"].as_str().unwrap().to_owned();
    assert!(content(0).contains("Ship on Friday."), "{}", content(0));
    assert!(
        content(0).contains("Read-only file system"),
        "{}",
        content(0)
    );
    assert!(content(1).contains("stdout:\nchanged\n"), "{}", content(1));
    assert_eq!(
        fs::read_to_string(root.join("notes.md")).unwrap(),
        "Ship on Friday.\n"
    );
    assert!(content(2).contains("cwd applies when the policy runs commands in the workspace"));
    let offered = requests[0].body["tools"].as_array().unwrap();
    let process = offered
        .iter()
        .find(|tool| tool["function"]["name"] == "process_run")
        .unwrap();
    assert!(process["function"]["parameters"]["properties"]["scratch"].is_object());
    assert!(process["function"]["parameters"]["properties"]["cwd"].is_null());
}

#[test]
fn configured_folders_and_the_network_reach_a_workspace_command_only_when_allowed() {
    let commands = [
        shell(
            "helper && cat \"$TOOLS/data.txt\" && echo more >> \"$CACHE/log\" && echo no > \"$TOOLS/data.txt\"",
        ),
        shell("ls /sys/class/net | wc -l"),
    ];
    let (fixture, server) = Fixture::new(script(&commands));
    fixture.workspace();
    let tools = fixture.root.path().join("tools");
    let cache = fixture.root.path().join("cache");
    fs::create_dir_all(tools.join("bin")).unwrap();
    fs::create_dir_all(&cache).unwrap();
    fs::write(tools.join("data.txt"), "toolchain data\n").unwrap();
    fs::write(tools.join("bin/helper"), "#!/bin/sh\necho helper ran\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(tools.join("bin/helper"), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let settings = format!(
        "policies = {{ build = {{ process = 'allow', process_mode = 'workspace', process_network = true }} }},\n  execution = {{ process = {{ path = {{ '{tools}/bin' }}, read = {{ '{tools}' }}, write = {{ '{cache}' }}, env = {{ TOOLS = '{tools}', CACHE = '{cache}' }} }} }},",
        tools = tools.display(),
        cache = cache.display(),
    );
    let Some((receipts, requests)) = run_commands(&fixture, server, &settings, commands.len())
    else {
        return;
    };
    let content = receipts[0]["content"].as_str().unwrap();
    assert!(
        content.contains("helper ran\ntoolchain data\n"),
        "{content}"
    );
    assert!(content.contains("Read-only file system"), "{content}");
    assert_eq!(fs::read_to_string(cache.join("log")).unwrap(), "more\n");
    assert_eq!(
        fs::read_to_string(tools.join("data.txt")).unwrap(),
        "toolchain data\n"
    );
    let description = requests[0].body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["function"]["name"] == "process_run")
        .unwrap()["function"]["description"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        description.contains("Network is available"),
        "{description}"
    );
}

#[test]
fn a_new_file_creates_its_folders_and_an_unknown_tool_lists_the_real_ones() {
    let call = |id: &str, name: &str, arguments: Value| {
        chat_call(name, arguments, true).replace("call_demo", id)
    };
    let (fixture, server) = Fixture::new(vec![
        call(
            "guess",
            "files_write",
            json!({"path":"src/lib.rs", "text":"fn main() {}\n"}),
        ),
        call(
            "nested",
            "files_edit",
            json!({"path":"src/deep/tree/lib.rs", "text":"pub fn total() {}\n"}),
        ),
        call(
            "patch",
            "files_patch",
            json!({"patch":"--- /dev/null\n+++ b/docs/guide/intro.md\n@@ -0,0 +1 @@\n+Welcome.\n"}),
        ),
        chat_text("Created."),
    ]);
    fs::write(
        fixture.root.path().join("config.lua"),
        format!(
            r#"return {{
  providers = {{ fixture = {{
    kind = 'openai_compatible', model = 'fixture-model', tool_mode = 'compatible',
    base_url = '{}', context_window = 65536,
  }} }},
  agents = {{ general = {{ budgets = {{ wall_seconds = 30 }} }} }},
  profiles = {{ general = {{ agent = 'general', provider = 'fixture', policy = 'approve-for-me' }} }},
}}
"#,
            fixture.endpoint
        ),
    )
    .unwrap();
    let root = fixture.workspace();
    let output = fixture
        .app()
        .arg("--workspace")
        .arg(&root)
        .args(["run", "--json", "Create the library."])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    server.join().unwrap();
    let journal = events(&output.stdout);
    let result = |call: &str| {
        journal
            .iter()
            .find(|event| event["event"] == "tool_finished" && event["result"]["call_id"] == call)
            .unwrap_or_else(|| panic!("missing receipt for {call}"))["result"]
            .clone()
    };
    let guess = result("guess");
    assert_eq!(guess["status"], "denied");
    let reason = guess["content"].as_str().unwrap();
    assert!(
        reason.starts_with("\"files_write\" is not available in this session. Available tools: ")
            && reason.contains("files_edit"),
        "{reason}"
    );
    assert_eq!(
        result("nested")["status"],
        "completed",
        "{}",
        result("nested")
    );
    assert_eq!(
        fs::read_to_string(root.join("src/deep/tree/lib.rs")).unwrap(),
        "pub fn total() {}\n"
    );
    if cfg!(target_os = "linux") {
        assert_eq!(
            result("patch")["status"],
            "completed",
            "{}",
            result("patch")
        );
        assert_eq!(
            fs::read_to_string(root.join("docs/guide/intro.md")).unwrap(),
            "Welcome.\n"
        );
    }
}

#[test]
fn the_machine_default_applies_to_policies_that_do_not_choose() {
    let commands = [shell("echo kept > kept.txt")];
    let (fixture, server) = Fixture::new(script(&commands));
    let root = fixture.workspace();
    let settings = "policies = { build = { process = 'allow' }, copy = { process = 'allow', process_mode = 'projection' } },\n  execution = { process = { mode = 'workspace', network = true } },";
    let Some((receipts, _)) = run_commands(&fixture, server, settings, commands.len()) else {
        return;
    };
    assert_eq!(receipts[0]["status"], "completed", "{}", receipts[0]);
    assert_eq!(fs::read_to_string(root.join("kept.txt")).unwrap(), "kept\n");
    let shown = successful(fixture.app().args(["config", "show"]).output().unwrap());
    let policy = |name: &str| {
        let start = shown.find(&format!("[\"{name}\"] = {{")).unwrap();
        shown[start..start + shown[start..].find("\n    },").unwrap()].to_owned()
    };
    let build = policy("build");
    assert!(
        build.contains("[\"process_mode\"] = \"workspace\""),
        "{build}"
    );
    assert!(build.contains("[\"process_network\"] = true"), "{build}");
    let copy = policy("copy");
    assert!(
        copy.contains("[\"process_mode\"] = \"projection\""),
        "{copy}"
    );
}

#[test]
fn a_background_command_keeps_running_until_the_model_stops_it() {
    let call = |index: usize, name: &str, arguments: Value| {
        chat_call(name, arguments, true).replace("call_demo", &format!("call-{index}"))
    };
    let server = "echo serving; while true; do sleep 1; echo tick; done";
    let replies = vec![
        call(0, "process_start", json!({"argv": ["sh", "-c", server]})),
        call(1, "process_output", json!({"number": 1, "wait_seconds": 3})),
        call(
            2,
            "process_start",
            json!({"argv": ["sh", "-c", "echo second"]}),
        ),
        call(3, "process_output", json!({})),
        call(4, "process_stop", json!({"number": 1})),
        call(5, "process_output", json!({"number": 9})),
        chat_text("Finished."),
    ];
    let (fixture, server_thread) = Fixture::new(replies);
    let settings = format!(
        "{WORKSPACE_POLICY} execution = {{ process = {{ background = {{ max_processes = 1 }} }} }},"
    );
    let Some((receipts, requests)) = run_commands(&fixture, server_thread, &settings, 6) else {
        return;
    };
    let content = |index: usize| receipts[index]["content"].as_str().unwrap().to_owned();
    let status = |index: usize| receipts[index]["status"].as_str().unwrap().to_owned();
    assert_eq!(status(0), "completed", "{}", content(0));
    assert!(
        content(0).starts_with("Started process 1."),
        "{}",
        content(0)
    );
    assert!(
        content(0).contains("New output:\nserving"),
        "{}",
        content(0)
    );
    assert!(
        content(1).starts_with("Process 1 is running"),
        "{}",
        content(1)
    );
    assert!(content(1).contains("tick"), "{}", content(1));
    assert!(
        !content(1).contains("New output:\nserving"),
        "{}",
        content(1)
    );
    // The limit refuses the call before it is offered for approval.
    assert_eq!(status(2), "invalid");
    assert!(
        content(2).contains("limit of 1 running background processes is reached"),
        "{}",
        content(2)
    );
    assert!(
        content(3).starts_with(&format!("Process 1: `sh -c {server}`, running for")),
        "{}",
        content(3)
    );
    assert!(
        content(4).starts_with("Process 1 was stopped after"),
        "{}",
        content(4)
    );
    assert_eq!(status(5), "failed");
    assert!(
        content(5).contains("there is no process 9"),
        "{}",
        content(5)
    );
    let offered: Vec<_> = requests[0].body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap().to_owned())
        .collect();
    for name in ["process_start", "process_output", "process_stop"] {
        assert!(offered.iter().any(|offered| offered == name), "{offered:?}");
    }
}
