use std::{fs, path::Path};

use alsvith_core::{
    Action, ActionContext, ActionResult, Call, Effect, Event, EventBody, Journal, Plan,
    PreparedTool, Tools,
};
use alsvith_local::{
    config::{LoadedConfig, Policy},
    store::{ResumeBlocker, Store},
    tools::{Toolbox, load_workspace, sandbox_available},
    workspace::Workspace,
};
use serde_json::{Value, json};
use tempfile::tempdir;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

fn test_action(cancel: CancellationToken) -> ActionContext {
    ActionContext {
        effect_id: Uuid::new_v4(),
        cancel,
    }
}

fn call(name: &str, arguments: Value) -> Call {
    Call {
        id: "fixture-call".into(),
        name: name.into(),
        arguments,
        continuation: None,
    }
}

fn toolbox(root: &Path, contained: bool) -> Toolbox {
    let workspace = Workspace::open(root, &[]).unwrap();
    Toolbox::new(
        Some(workspace),
        Policy::default(),
        None,
        true,
        true,
        contained,
    )
    .unwrap()
}

fn require_action(tool: PreparedTool) -> Box<dyn Action> {
    let PreparedTool::Action(action) = tool else {
        panic!("expected an executable action")
    };
    action
}

async fn apply(tool: PreparedTool) -> ActionResult {
    require_action(tool)
        .execute(test_action(CancellationToken::new()))
        .await
}

#[cfg(unix)]
#[test]
fn workspace_filters_outside_paths_links_and_credentials() {
    let directory = tempdir().unwrap();
    let workspace = directory.path().join("workspace");
    fs::create_dir(&workspace).unwrap();
    fs::write(directory.path().join("outside"), "private").unwrap();
    fs::write(workspace.join("note.md"), "public").unwrap();
    fs::write(workspace.join(".env.local"), "fixture-secret").unwrap();
    let private_paths = [
        ".alsvith/config.lua",
        ".alsvith-recovery-note",
        ".ssh/id_ed25519",
        "deploy.pem",
    ];
    for path in private_paths {
        let file = workspace.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "fixture-private").unwrap();
    }
    std::os::unix::fs::symlink(directory.path().join("outside"), workspace.join("linked")).unwrap();
    fs::hard_link(
        directory.path().join("outside"),
        workspace.join("hard-link"),
    )
    .unwrap();
    let opened = Workspace::open(&workspace, &[]).unwrap();
    assert_eq!(opened.read(Path::new("note.md")).unwrap(), "public");
    for target in ["../outside", "linked", "hard-link", ".env.local"]
        .into_iter()
        .chain(private_paths)
    {
        assert!(opened.read(Path::new(target)).is_err(), "{target}");
    }
    assert_eq!(opened.list(Path::new("")).unwrap(), [Path::new("note.md")]);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn approved_edit_requires_the_reviewed_file_version() {
    let directory = tempdir().unwrap();
    let toolbox = toolbox(directory.path(), false);
    let target = directory.path().join("note.md");
    fs::write(&target, "old\n").unwrap();
    let request = call("files_edit", json!({"path":"note.md","text":"new\n"}));
    let action = toolbox.prepare(&request).await.unwrap();
    let PreparedTool::Action(ref planned) = action else {
        panic!("expected an edit")
    };
    assert!(planned.plan().preview.contains("-old\n+new"));
    fs::write(&target, "another editor\n").unwrap();
    assert!(matches!(apply(action).await, ActionResult::Rejected(_)));
    assert_eq!(fs::read_to_string(&target).unwrap(), "another editor\n");
    let action = toolbox.prepare(&request).await.unwrap();
    match apply(action).await {
        ActionResult::Completed { .. } => {}
        ActionResult::Rejected(reason) | ActionResult::Uncertain(reason) => {
            panic!("reviewed edit did not complete: {reason}")
        }
    }
    assert_eq!(fs::read_to_string(&target).unwrap(), "new\n");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn approved_edit_preserves_permissions_changed_during_review() {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempdir().unwrap();
    let toolbox = toolbox(directory.path(), false);
    let target = directory.path().join("note.md");
    fs::write(&target, "before review\n").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
    let action = toolbox
        .prepare(&call(
            "files_edit",
            json!({"path":"note.md","text":"reviewed edit\n"}),
        ))
        .await
        .unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
    assert!(matches!(apply(action).await, ActionResult::Rejected(_)));
    assert_eq!(
        fs::metadata(&target).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert_eq!(fs::read_to_string(target).unwrap(), "before review\n");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn creation_refuses_to_replace_a_file_created_during_review() {
    let directory = tempdir().unwrap();
    let toolbox = toolbox(directory.path(), false);
    let action = toolbox
        .prepare(&call(
            "files_edit",
            json!({"path":"new.txt","text":"agent"}),
        ))
        .await
        .unwrap();
    let target = directory.path().join("new.txt");
    fs::write(&target, "user").unwrap();
    assert!(matches!(apply(action).await, ActionResult::Rejected(_)));
    assert_eq!(fs::read_to_string(target).unwrap(), "user");
}

#[cfg(unix)]
#[test]
fn imported_config_updates_and_project_scope_are_detected() {
    let directory = tempdir().unwrap();
    let config = directory.path().join("config.lua");
    let layered = directory.path().join("layered");
    fs::create_dir(&layered).unwrap();
    let imported = layered.join("extra.lua");
    fs::write(layered.join("prompt.md"), "Imported instruction.").unwrap();
    fs::write(
        &config,
        r#"return {
  imports = { "layered/extra.lua" },
  ui = {
    theme = "mono",
  },
}"#,
    )
    .unwrap();
    fs::write(
        &imported,
        r#"return {
  ui = {
    theme = "default",
    layout = "compact",
  },
  agents = { general = { system_prompt_file = "prompt.md" } },
}"#,
    )
    .unwrap();
    let effective = LoadedConfig::load(config.clone()).unwrap();
    assert_eq!(effective.settings.ui.theme, "mono");
    assert_eq!(effective.settings.ui.layout, "compact");
    assert_eq!(effective.sources["ui.layout"], imported);
    let exported = directory.path().join("effective.lua");
    fs::write(&exported, effective.as_lua().unwrap()).unwrap();
    let reloaded = LoadedConfig::load(exported).unwrap();
    let (name, profile) = reloaded.profile(Some("general")).unwrap();
    assert_eq!(name, "general");
    assert!(
        reloaded
            .instructions(reloaded.agent(&profile.agent).unwrap())
            .unwrap()
            .ends_with("Imported instruction.")
    );
    effective.scope.validate().unwrap();
    fs::write(
        &imported,
        r#"return {
  ui = {
    layout = "transcript",
  },
}"#,
    )
    .unwrap();
    assert!(effective.scope.validate().is_err());
    fs::write(
        &imported,
        r#"return {
  imports = { "extra.lua" },
}"#,
    )
    .unwrap();
    assert!(effective.scope.validate().is_ok());
    assert!(LoadedConfig::load(config).is_err());

    let project_dir = directory.path().join(".alsvith");
    fs::create_dir(&project_dir).unwrap();
    let project = project_dir.join("config.lua");
    fs::write(
        &project,
        r#"return {
  workspace = {
    exclude = { "private.txt" },
  },
}"#,
    )
    .unwrap();
    let (workspace, _, _) = load_workspace(directory.path(), &[], true).unwrap();
    fs::write(directory.path().join("private.txt"), "fixture").unwrap();
    assert!(workspace.read(Path::new("private.txt")).is_err());
    fs::write(
        &project,
        r#"return {
  providers = {
    untrusted = {
      model = "foo",
    },
  },
}"#,
    )
    .unwrap();
    assert!(workspace.validate_scope().is_err());
    assert!(load_workspace(directory.path(), &[], true).is_err());
    assert!(load_workspace(directory.path(), &[], false).is_ok());
}

#[tokio::test]
async fn session_lock_and_incomplete_effect_survive_opening_a_new_store() {
    let directory = tempdir().unwrap();
    let data = directory.path().join("data");
    let store = Store::open(&data).unwrap();
    let session = Uuid::new_v4();
    let effect = Uuid::new_v4();
    let model = "fixture".to_owned();
    let scope = "scope".to_owned();

    let owner = store.acquire_session(session).unwrap();
    let observer = Store::open(&data).unwrap();
    assert!(observer.acquire_session(session).is_err());
    owner
        .open(false, scope.clone(), model.clone(), None)
        .await
        .unwrap();
    for body in [
        EventBody::UserMessage {
            text: "Findable fixture".into(),
            images: Vec::new(),
        },
        EventBody::ToolStarted {
            id: effect,
            call_id: "save_note".into(),
            name: "files_edit".into(),
            plan: Plan {
                effect: Effect::WorkspaceEdit,
                target: "note.md".into(),
                preview: "save".into(),
            },
            recovery_hint: None,
        },
    ] {
        owner
            .append(&Event {
                session_id: session,
                run_id: Uuid::new_v4(),
                sequence: None,
                body,
            })
            .await
            .unwrap();
    }
    let live = observer
        .session_history(session, scope.clone(), None)
        .await
        .unwrap();
    assert!(matches!(
        live.state.resume_blocker,
        Some(ResumeBlocker::Active)
    ));
    assert_eq!(live.state.title, "Findable fixture");
    drop(owner);
    drop(store);
    let stored = observer
        .session_history(session, scope.clone(), None)
        .await
        .unwrap();
    assert!(matches!(
        stored.state.resume_blocker,
        Some(ResumeBlocker::PendingEffect(pending)) if pending.id == effect
    ));
    let mismatched = observer
        .session_history(session, "different destination".into(), None)
        .await
        .unwrap();
    assert!(
        matches!(mismatched.state.resume_blocker, Some(ResumeBlocker::ScopeMismatch { model, .. }) if model == "fixture")
    );
    assert_eq!(mismatched.events.len(), stored.events.len());
    assert!(
        observer
            .acquire_session(session)
            .unwrap()
            .open(true, scope.clone(), model.clone(), None)
            .await
            .is_err()
    );
    Store::open(&data)
        .unwrap()
        .acknowledge(session, effect)
        .await
        .unwrap();
    assert!(
        observer
            .session_history(session, scope.clone(), None)
            .await
            .unwrap()
            .state
            .resume_blocker
            .is_none()
    );
    assert_eq!(
        observer
            .acquire_session(session)
            .unwrap()
            .open(true, scope, model, None)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(observer.search("Findable").await.unwrap().len(), 1);
    observer.delete(session).await.unwrap();
    assert!(observer.search("Findable").await.unwrap().is_empty());
}

#[tokio::test]
async fn web_plan_rejects_private_addresses_and_non_https() {
    let toolbox = Toolbox::new(None, Policy::default(), None, true, false, false).unwrap();
    for url in [
        "https://127.1/",
        "https://[::ffff:127.0.0.1]/",
        "https://169.254.169.254/",
        "https://10.0.0.3/",
        "http://example.com/",
        "https://user@example.com/",
        "https://example.com:8443/",
    ] {
        assert!(
            toolbox
                .prepare(&call("web_fetch", json!({"url":url})))
                .await
                .is_err(),
            "{url}"
        );
    }
    let public = toolbox
        .prepare(&call("web_fetch", json!({"url":"https://example.com/"})))
        .await
        .unwrap();
    assert_eq!(require_action(public).plan().target, "https://example.com/");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn contained_process_has_a_projected_writable_copy_and_no_host_credentials() {
    if !sandbox_available().await {
        eprintln!("Bubblewrap unavailable on this host");
        return;
    }
    let directory = tempdir().unwrap();
    fs::write(directory.path().join("note.txt"), "test input\n").unwrap();
    fs::write(directory.path().join(".env"), "fixture-secret").unwrap();
    let toolbox = toolbox(directory.path(), true);
    let action = toolbox.prepare(&call("process_run", json!({
        "argv":["sh","-c","test ! -e .env && test ! -d /home && cat note.txt && printf scratch > marker && cat marker"],
        "scratch":true,
    }))).await.unwrap();
    let ActionResult::Completed { content, .. } = apply(action).await else {
        panic!("contained process failed")
    };
    assert!(content.contains("exit status: 0"), "{content}");
    assert!(content.contains("test input\nscratch"), "{content}");
    assert!(!directory.path().join("marker").exists());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn isolated_process_cancellation_terminates_the_action() {
    if !sandbox_available().await {
        eprintln!("Bubblewrap unavailable on this host");
        return;
    }
    let directory = tempdir().unwrap();
    let toolbox = toolbox(directory.path(), true);
    let action = toolbox
        .prepare(&call("process_run", json!({"argv":["sleep","30"]})))
        .await
        .unwrap();
    let cancel = CancellationToken::new();
    let (result, ()) = tokio::join!(
        tokio::time::timeout(
            std::time::Duration::from_secs(6),
            require_action(action).execute(test_action(cancel.clone()))
        ),
        async {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            cancel.cancel();
        },
    );
    assert!(matches!(result.unwrap(), ActionResult::Rejected(_)));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn contained_process_has_no_external_network_interface() {
    if !sandbox_available().await || !Path::new("/usr/bin/python3").is_file() {
        eprintln!("Bubblewrap or Python unavailable on this host");
        return;
    }
    let directory = tempdir().unwrap();
    let toolbox = toolbox(directory.path(), true);
    let action = toolbox.prepare(&call("process_run", json!({
        "argv":["python3","-I","-S","-c","import socket; assert all(name == 'lo' for _, name in socket.if_nameindex()); print('no external interfaces')"]
    }))).await.unwrap();
    let ActionResult::Completed { content, .. } = apply(action).await else {
        panic!("contained process failed")
    };
    assert!(content.contains("exit status: 0"), "{content}");
    assert!(content.contains("no external interfaces"), "{content}");
}
