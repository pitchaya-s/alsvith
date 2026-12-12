use std::sync::{Arc, Mutex};

use alsvith_core::{Event, EventBody, MAX_REASONING_SUMMARY_BYTES};
use tokio::sync::mpsc;

use super::controller::Update;
use crate::safe_text;

pub(super) const TEXT_LIMIT: usize = 64 * 1024;

/// Pending previews share one queue item per turn. Journaled events close the
/// batch so the consumer sees model starts, previews and settlement in order.
#[derive(Default)]
pub(super) struct Relay {
    pending: Mutex<Option<Arc<Batch>>>,
}

#[derive(Default)]
pub(super) struct Batch {
    events: Mutex<Vec<Event>>,
}

impl Batch {
    pub(super) fn take(&self) -> Vec<Event> {
        std::mem::take(&mut *self.events.lock().expect("preview batch"))
    }
}

impl Relay {
    pub(super) fn send(&self, tx: &mpsc::UnboundedSender<Update>, mut event: Event) {
        let mut pending = self.pending.lock().expect("preview relay");
        let Some(step) = preview_step(&event) else {
            *pending = None;
            let _ = tx.send(Update::Event(Box::new(event)));
            return;
        };
        if let Some((text, limit)) = preview_text(&mut event.body) {
            *text = safe_text(text);
            text.truncate(text.floor_char_boundary(limit));
        }
        if let Some(batch) = pending.as_ref() {
            let mut events = batch.events.lock().expect("preview batch");
            if events.last().is_some_and(|last| {
                last.session_id == event.session_id
                    && last.run_id == event.run_id
                    && preview_step(last) == Some(step)
            }) {
                merge(&mut events, event);
                return;
            }
        }
        let batch = Arc::new(Batch {
            events: Mutex::new(vec![event]),
        });
        *pending = Some(batch.clone());
        let _ = tx.send(Update::Preview(batch));
    }
}

fn preview_step(event: &Event) -> Option<u32> {
    if event.sequence.is_some() {
        return None;
    }
    match &event.body {
        EventBody::TextDelta { step, .. }
        | EventBody::ReasoningSummaryDelta { step, .. }
        | EventBody::ToolCallProgress { step, .. } => Some(*step),
        _ => None,
    }
}

fn preview_text(body: &mut EventBody) -> Option<(&mut String, usize)> {
    match body {
        EventBody::TextDelta { text, .. } => Some((text, TEXT_LIMIT)),
        EventBody::ReasoningSummaryDelta { text, .. } => Some((text, MAX_REASONING_SUMMARY_BYTES)),
        _ => None,
    }
}

fn merge(events: &mut Vec<Event>, mut event: Event) {
    let kind = std::mem::discriminant(&event.body);
    if let Some(index) = events
        .iter()
        .position(|prior| std::mem::discriminant(&prior.body) == kind)
    {
        let mut prior = events.remove(index);
        if let Some((text, limit)) = preview_text(&mut prior.body)
            && let Some((delta, _)) = preview_text(&mut event.body)
        {
            let room = limit.saturating_sub(text.len());
            text.push_str(&delta[..delta.floor_char_boundary(room.min(delta.len()))]);
            event = prior;
        }
    }
    events.push(event);
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn a_burst_is_bounded_and_cannot_overtake_settlement() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let relay = Relay::default();
        let session_id = Uuid::new_v4();
        let run_id = Uuid::new_v4();
        let event = |sequence, body| Event {
            session_id,
            run_id,
            sequence,
            body,
        };
        for _ in 0..256 {
            relay.send(
                &tx,
                event(
                    None,
                    EventBody::TextDelta {
                        text: "é".into(),
                        step: 1,
                    },
                ),
            );
        }
        relay.send(
            &tx,
            event(
                None,
                EventBody::TextDelta {
                    text: "x".repeat(TEXT_LIMIT),
                    step: 1,
                },
            ),
        );
        relay.send(&tx, event(Some(7), EventBody::RunPaused));
        relay.send(
            &tx,
            event(
                None,
                EventBody::TextDelta {
                    text: "later".into(),
                    step: 1,
                },
            ),
        );

        let Update::Preview(first) = rx.try_recv().unwrap() else {
            panic!("first preview")
        };
        let mut first = first.take();
        assert_eq!(first.len(), 1);
        let EventBody::TextDelta { text, .. } = first.remove(0).body else {
            panic!("text")
        };
        assert_eq!(text.len(), TEXT_LIMIT);
        assert!(text.starts_with(&"é".repeat(256)));
        assert!(
            matches!(rx.try_recv().unwrap(), Update::Event(event) if event.sequence == Some(7))
        );
        let Update::Preview(later) = rx.try_recv().unwrap() else {
            panic!("later preview")
        };
        assert!(
            matches!(&later.take()[0].body, EventBody::TextDelta { text, .. } if text == "later")
        );
        assert!(rx.try_recv().is_err());
    }
}
