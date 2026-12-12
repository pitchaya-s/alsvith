use alsvith_core::Planning;
use alsvith_local::session::{PlanLink, Scheduling};
use alsvith_local::{
    config::{ActionArgs, PickerPlacement},
    engine::Invocation,
    service::SessionService,
};
use alsvith_protocol::{PlanDraft, PlanPhase};
use anyhow::Result;
use crossterm::event::KeyEvent;
use uuid::Uuid;

use crate::{
    safe_text,
    tui::{
        composer::Editor,
        keys,
        picker::{Choice, Kind, Picker, Selection},
        state::first_line,
        view::{Overlay, PlanView, plan_fits},
    },
};

use super::{Controller, Page, Update, input::edit_key};

pub(super) struct PlanPage {
    id: Uuid,
    draft: Option<PlanDraft>,
    pub back: Box<Picker>,
    pub scroll: usize,
    editing: bool,
    notes: Editor,
    sending: bool,
    notice: Option<String>,
}

impl PlanPage {
    pub(super) fn paste(&mut self, text: &str) {
        if self.editing && !self.sending {
            self.notes.insert(text);
        }
    }

    pub(super) fn overlay<'a>(&'a self, recipient: &'a str) -> Overlay<'a> {
        Overlay::Plan(PlanView {
            draft: self.draft.as_ref(),
            recipient,
            notes: self.editing.then_some(&self.notes),
            notice: self.notice.as_deref(),
            sending: self.sending,
            scroll: self.scroll,
            dockable: self.back.placement == PickerPlacement::Inspector,
        })
    }

    pub(super) fn id(&self) -> Uuid {
        self.id
    }

    fn phase(&self) -> Option<PlanPhase> {
        self.draft.as_ref().map(|draft| draft.summary.phase)
    }
}

impl Controller {
    pub(super) fn open_plans(&mut self, query: &str, args: &ActionArgs) {
        self.open_picker(
            Kind::Plans,
            query.into(),
            None,
            args.sort_by,
            args.placement,
        );
    }

    pub(super) fn fetch_plans(&mut self) {
        if !self.session().opened
            || !matches!(&self.page, Some(Page::Pick(picker)) if picker.kind == Kind::Plans)
        {
            return;
        }
        let session = self.current;
        let service = SessionService::new(self.session().engine.store.clone());
        let request = self.next_request();
        let Some(Page::Pick(picker)) = &mut self.page else {
            return;
        };
        picker.request = request;
        picker.loading = true;
        let tx = self.tx.settled.clone();
        tokio::spawn(async move {
            let choices = service.list_plans(session).await.map(|plans| {
                plans
                    .into_iter()
                    .map(|plan| Choice {
                        primary: first_line(&plan.title),
                        detail: format!("{} · {}", plan.phase.label(), plan.target.request_id),
                        select: Selection::Plan(plan.target.request_id),
                    })
                    .collect()
            });
            let _ = tx.send(Update::Choices(request, choices, false));
        });
    }

    pub(super) fn open_plan(&mut self, id: Uuid, back: Box<Picker>) {
        self.set_page(Some(Page::Plan(Box::new(PlanPage {
            id,
            draft: None,
            back,
            scroll: 0,
            editing: false,
            notes: Editor::default(),
            sending: false,
            notice: None,
        }))));
        self.read_plan(id, false);
    }

    fn read_plan(&mut self, id: Uuid, discard: bool) {
        let service = SessionService::new(self.session().engine.store.clone());
        let request = self.next_request();
        let tx = self.tx.settled.clone();
        tokio::spawn(async move {
            let result = if discard {
                service.discard_plan(id).await
            } else {
                service.plan(id).await
            };
            let _ = tx.send(Update::PlanLoaded(request, result));
        });
    }

    pub(super) fn plan_loaded(&mut self, result: Result<PlanDraft>) {
        let Some(Page::Plan(page)) = &mut self.page else {
            return;
        };
        page.sending = false;
        match result {
            Ok(draft)
                if draft.summary.target.session_id == self.current
                    && draft.summary.target.request_id == page.id =>
            {
                page.draft = Some(draft);
                page.notice = None;
            }
            Ok(_) => page.notice = Some("This plan belongs to another conversation".into()),
            Err(error) => page.notice = Some(safe_text(&format!("{error:#}"))),
        }
    }

    pub(super) fn plan_binding(&mut self, chord: &str, press: Option<(u16, u16)>) -> bool {
        let binding = self
            .session()
            .engine
            .config
            .settings
            .ui
            .keys
            .plan
            .get(chord)
            .cloned();
        let Some(binding) = binding else {
            return false;
        };
        let Some(Page::Plan(page)) = &mut self.page else {
            return false;
        };
        let action = binding.action();
        if matches!(action, "view.dismiss" | "panel.focus") {
            if action == "panel.focus" {
                self.toggle_panel_focus();
            } else if page.editing && !page.sending {
                page.editing = false;
            } else {
                self.dismiss();
            }
            return true;
        }
        if page.sending {
            return true;
        }
        let ready =
            self.painted_plan == Some(page.id) && press.is_some_and(|(w, h)| plan_fits(w, h));
        let phase = page.phase();
        let delivery = binding
            .args()
            .and_then(|args| args.delivery)
            .unwrap_or_default();
        if page.editing {
            match action {
                "editor.newline" => page.notes.insert("\n"),
                "editor.undo" => page.notes.undo(),
                "editor.redo" => page.notes.redo(),
                "plan.submit_revision" if ready => self.submit_plan(false, delivery),
                "plan.submit_revision" => {}
                _ => return false,
            }
        } else {
            match action {
                "view.scroll" => {
                    let delta = binding.args().map_or(1, ActionArgs::step_delta);
                    page.scroll = page.scroll.saturating_add_signed(delta);
                }
                "plan.revise" if ready && phase == Some(PlanPhase::Ready) => {
                    page.editing = true;
                    page.notice = None;
                }
                "plan.apply" if ready && phase == Some(PlanPhase::Ready) => {
                    self.submit_plan(true, delivery)
                }
                "plan.discard"
                    if ready
                        && matches!(
                            phase,
                            Some(
                                PlanPhase::Ready | PlanPhase::Interrupted | PlanPhase::Unavailable
                            )
                        ) =>
                {
                    let id = page.id;
                    page.sending = true;
                    self.read_plan(id, true);
                }
                _ => return false,
            }
        }
        true
    }

    pub(super) fn plan_key(&mut self, key: KeyEvent, press: Option<(u16, u16)>, width: u16) {
        if let Some(chord) = keys::chord(key)
            && self.plan_binding(&chord, press)
        {
            return;
        }
        let engine = self.session().engine.clone();
        let settings = &engine.config.settings.ui;
        let width = self
            .viewports()
            .and_then(|view| view.dock)
            .map_or(width, |dock| dock.width);
        let width = width.min(settings.reading_width.unwrap_or(width));
        let width = usize::from(width.saturating_sub(2).max(1));
        if let Some(Page::Plan(page)) = &mut self.page
            && page.editing
            && !page.sending
        {
            edit_key(&mut page.notes, key, width, &settings.keys, false);
        }
    }

    fn submit_plan(&mut self, apply: bool, delivery: Scheduling) {
        let Some(Page::Plan(page)) = &mut self.page else {
            return;
        };
        let prompt = if apply {
            String::new()
        } else {
            page.notes.text().to_owned()
        };
        if !apply && prompt.trim().is_empty() {
            page.notice = Some("Enter instructions for the revision".into());
            return;
        }
        let id = page.id;
        let plan = if apply {
            PlanLink::Apply(id)
        } else {
            PlanLink::Revise(id)
        };
        let sent = self.queue_or_start(Invocation {
            prompt,
            plan: Some(plan),
            planning: (!apply).then(Planning::default),
            scheduling: delivery,
            ..Invocation::default()
        });
        let notice = (!sent).then(|| self.session().notice.clone());
        if let Some(Page::Plan(page)) = &mut self.page {
            page.sending = sent;
            page.notice = notice;
        }
    }

    pub(super) fn plan_submitted(&mut self, session: Uuid, link: PlanLink, error: Option<String>) {
        if self.current != session {
            return;
        }
        let Some(Page::Plan(page)) = &mut self.page else {
            return;
        };
        if page.id != link.draft() {
            return;
        }
        if let Some(error) = error {
            page.sending = false;
            page.notice = Some(error);
        } else {
            self.set_page(None);
            self.next_request();
        }
    }
}
