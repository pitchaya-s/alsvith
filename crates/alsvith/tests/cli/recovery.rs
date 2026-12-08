use alsvith_core::{Effect, Event, EventBody, Journal, Plan};
use alsvith_local::store::Store;
use serde_json::Value;
use uuid::Uuid;

use super::{Fixture, successful};

#[tokio::test]
async fn pending_effects_are_inspectable_and_require_the_session_lease_to_acknowledge() {
    let (fixture, _) = Fixture::new(Vec::new());
    let store = Store::open(&fixture.root.path().join("data")).unwrap();
    let session = Uuid::new_v4();
    let effect = Uuid::new_v4();
    let owner = store.acquire_session(session).unwrap();
    owner
        .open(false, "fixture".into(), "fixture".into(), None)
        .await
        .unwrap();
    owner
        .append(&Event {
            session_id: session,
            run_id: Uuid::new_v4(),
            sequence: None,
            body: EventBody::ToolStarted {
                id: effect,
                call_id: "replace_notes".into(),
                name: "files_edit".into(),
                plan: Plan {
                    effect: Effect::WorkspaceEdit,
                    target: "notes.md".into(),
                    preview: "Reviewed draft".into(),
                },
                recovery_hint: Some(
                    "Check for .alsvith-recovery-fixture-* beside notes.md.".into(),
                ),
            },
        })
        .await
        .unwrap();

    let session_arg = session.to_string();
    let effect_arg = effect.to_string();
    let pending = || {
        let output = fixture
            .app()
            .args(["sessions", "pending", &session_arg, "--json"])
            .output()
            .unwrap();
        serde_json::from_str::<Value>(&successful(output)).unwrap()
    };
    let acknowledge = || {
        fixture
            .app()
            .args(["sessions", "acknowledge", &session_arg, &effect_arg])
            .output()
            .unwrap()
    };
    let listing = pending();
    assert_eq!(listing[0]["id"], effect_arg);
    assert_eq!(
        listing[0]["description"],
        "files_edit · notes.md\nCheck for .alsvith-recovery-fixture-* beside notes.md."
    );
    assert!(!acknowledge().status.success());
    assert_eq!(pending(), listing);

    drop(owner);
    successful(acknowledge());
    assert!(pending().as_array().unwrap().is_empty());
    let journal = store.events(session).await.unwrap();
    assert!(
        matches!(journal.last().unwrap().body, EventBody::EffectAcknowledged { id, restored: false } if id == effect)
    );
}
