use std::time::Duration;

use alsvith_core::{Decision, Effect, Event, EventBody, Journal, Plan, Review};
use alsvith_local::{service::SessionService, store::Store};
use alsvith_protocol::{ReviewTarget, Status, TaskTarget};
use anyhow::Result;
use rusqlite::{Connection, params};
use serde_json::json;
use tempfile::tempdir;
use tokio::sync::oneshot;
use uuid::Uuid;

#[tokio::test]
async fn activity_controls_require_the_matching_parent_session_and_request() -> Result<()> {
    let directory = tempdir()?;
    let path = directory.path().join("data");
    let store = Store::open(&path)?;
    let parent = Uuid::new_v4();
    let unrelated = Uuid::new_v4();
    let child = Uuid::new_v4();
    let request = Uuid::new_v4();
    let archived = TaskTarget {
        session_id: child,
        request_id: child,
    };
    {
        let db = Connection::open(path.join("sessions.sqlite3"))?;
        for session in [parent, unrelated, child] {
            db.execute(
                "INSERT INTO sessions (id, scope, model) VALUES (?1, 'test-scope', 'test-model')",
                [session.to_string()],
            )?;
        }
        let input = json!({
            "prompt": "Read a workshop note.",
            "agent": "reviewer",
            "delegation": {"parent_session": parent}
        })
        .to_string();
        for (request, status) in [(child, "completed"), (request, "running")] {
            db.execute(
                "INSERT INTO turn_queue (request_id, session_id, profile, input, status, first_sequence)
                 VALUES (?1, ?2, 'reviewer', ?3, ?4, 1)",
                params![request.to_string(), child.to_string(), input, status],
            )?;
        }
    }

    let owner = store.acquire_session(child)?;
    let review = Review {
        id: Uuid::new_v4(),
        call_id: Some("read-note".into()),
        tool: "files_read".into(),
        plan: Plan {
            effect: Effect::WorkspaceRead,
            target: "note.md".into(),
            preview: "Read the workshop note.".into(),
        },
        remember: None,
    };
    let target = ReviewTarget {
        task: TaskTarget {
            session_id: child,
            request_id: request,
        },
        id: review.id,
    };
    owner
        .append(&Event {
            session_id: child,
            run_id: Uuid::new_v4(),
            sequence: None,
            body: EventBody::ApprovalRequired {
                review: review.clone(),
            },
        })
        .await?;

    let (registered, ready) = oneshot::channel();
    let waiting_store = store.clone();
    let waiting = tokio::spawn(async move {
        waiting_store
            .request_review(child, review, move |_| {
                let _ = registered.send(());
            })
            .await
    });
    tokio::time::timeout(Duration::from_secs(3), ready).await??;

    let service = SessionService::new(store.clone());
    let missing = ReviewTarget {
        task: archived,
        ..target
    };
    assert!(service.activity(unrelated).await?.reviews.is_empty());
    assert!(service.activity_review(unrelated, target).await.is_err());
    assert!(
        service
            .cancel_activity(unrelated, target.task)
            .await
            .is_err()
    );
    assert!(
        service
            .decide_activity_review(parent, missing, true, None)
            .await
            .is_err()
    );
    let active = service.activity(parent).await?;
    assert_eq!(active.reviews.len(), 1);
    assert_eq!(active.reviews[0].target, target);
    assert_eq!(active.children[0].receipt.status, Status::Running);
    assert!(!active.children[0].receipt.cancel_requested);
    assert_eq!(
        service.activity_review(parent, target).await?.approved,
        None
    );

    assert_eq!(
        service
            .decide_activity_review(parent, target, false, None)
            .await?
            .approved,
        Some(false)
    );
    let decision = tokio::time::timeout(Duration::from_secs(3), waiting).await???;
    assert!(matches!(decision, Decision::Decline));
    Ok(())
}
