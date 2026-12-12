use alsvith_local::{
    config::{ActionArgs, PickerPlacement, PickerSort, PromptAutoOpen},
    service::SessionService,
};
use alsvith_protocol::{ProposedReview, RememberApproval, Review, ReviewTarget};
use anyhow::Result;
use uuid::Uuid;

use crate::{
    safe_text,
    tui::{
        picker::{Choice, Kind, Picker, Selection},
        view::{Overlay, ReviewContent},
    },
};

use super::{Controller, Modal, Page, PaintedReview, Update, activity::task_label};

pub(super) struct ReviewPage {
    pub target: ReviewTarget,
    pub proposal: Option<ProposedReview>,
    pub scroll: usize,
    origin: Option<String>,
    remember: Option<RememberApproval>,
    deciding: bool,
}

impl ReviewPage {
    pub(super) fn overlay(&self) -> Overlay<'_> {
        match &self.proposal {
            Some(request) => Overlay::Review {
                content: ReviewContent::Tool(request),
                origin: self.origin.as_deref(),
                remember: self.remember,
                deciding: self.deciding,
                scroll: self.scroll,
            },
            None => Overlay::Detail {
                title: "Loading approval",
                body: "",
                scroll: 0,
                dockable: false,
                diff: false,
            },
        }
    }
}

impl Controller {
    pub(super) fn open_reviews(
        &mut self,
        query: String,
        sort: Option<PickerSort>,
        placement: Option<PickerPlacement>,
        list: bool,
    ) {
        let single = self.session().activity.as_ref().and_then(|activity| {
            match activity.reviews.as_slice() {
                [review] => Some(review.target),
                _ => None,
            }
        });
        if let Some(target) = single
            && query.is_empty()
            && sort.is_none()
            && placement.is_none()
            && !list
        {
            self.open_review(target, None);
        } else {
            self.open_picker(Kind::Reviews, query, None, sort, placement);
            self.refresh_activity_now();
        }
    }

    pub(super) fn review_choices(&self) -> Vec<Choice> {
        let session = self.session();
        let Some(activity) = &session.activity else {
            return Vec::new();
        };
        activity
            .reviews
            .iter()
            .map(|review| {
                let primary = self.review_origin(review.target).map_or_else(
                    || review.tool.clone(),
                    |origin| format!("{} · {origin}", review.tool),
                );
                Choice {
                    primary,
                    detail: review.subject.clone(),
                    select: Selection::Review(review.target),
                }
            })
            .collect()
    }

    pub(super) fn open_review(&mut self, target: ReviewTarget, back: Option<Box<Picker>>) {
        let origin = self.review_origin(target);
        let session = self.current;
        let service = SessionService::new(self.session().engine.store.clone());
        let shown = &mut self.session_mut().shown_reviews;
        if !shown.contains(&target.id) {
            shown.push(target.id);
        }
        if let Some(picker) = back {
            self.set_page(Some(Page::Pick(picker)));
        }
        self.set_modal(Some(Modal::Review(Box::new(ReviewPage {
            target,
            proposal: None,
            scroll: 0,
            origin,
            remember: None,
            deciding: false,
        }))));
        let tx = self.tx.settled.clone();
        tokio::spawn(async move {
            let result = service.activity_review(session, target).await;
            let _ = tx.send(Update::ReviewLoaded(session, target, result));
        });
    }

    fn review_origin(&self, target: ReviewTarget) -> Option<String> {
        let task = self
            .session()
            .activity
            .as_ref()?
            .children
            .iter()
            .find(|task| task.receipt.target() == target.task)?;
        let child = task.receipt.session_id.simple().to_string();
        Some(safe_text(&format!(
            "Child {} · {} · {}",
            task.receipt.profile,
            &child[..8],
            task_label(task)
        )))
    }

    pub(super) fn sync_reviews(&mut self) -> bool {
        let closing = match &self.modal {
            Some(Modal::Review(page)) if !page.deciding => Some(page.target),
            _ => None,
        };
        let session = self.session_mut();
        let Some(activity) = &session.activity else {
            return false;
        };
        session.shown_reviews.retain(|id| {
            activity
                .reviews
                .iter()
                .any(|review| review.target.id == *id)
        });
        let dismissed = closing.is_some_and(|target| {
            !activity
                .reviews
                .iter()
                .any(|review| review.target == target)
        });
        if dismissed {
            self.dismiss_modal();
        }
        self.auto_open_review() || dismissed
    }

    fn auto_open_review(&mut self) -> bool {
        if self.page_has_focus() {
            return false;
        }
        let session = self.session();
        let automatic = match session.engine.config.settings.ui.reviews.auto_open {
            PromptAutoOpen::Local => session.task.is_some(),
            PromptAutoOpen::Always => true,
            PromptAutoOpen::Manual => false,
        };
        if automatic
            && let Some(review) = session
                .activity
                .iter()
                .flat_map(|activity| &activity.reviews)
                .find(|review| !session.shown_reviews.contains(&review.target.id))
        {
            self.open_review(review.target, None);
            return true;
        }
        false
    }

    pub(super) fn review_loaded(
        &mut self,
        session: Uuid,
        target: ReviewTarget,
        result: Result<Review>,
    ) {
        if self.current != session {
            return;
        }
        let Some(Modal::Review(page)) = &mut self.modal else {
            return;
        };
        if page.target != target {
            return;
        }
        match result {
            Ok(review) => page.proposal = Some(review.review),
            Err(error) => {
                self.dismiss_modal();
                self.activity_notice(format!("Approval unavailable · {error:#}"));
                self.refresh_activity_now();
            }
        }
    }

    pub(super) fn prepare_remembered_review(&mut self, args: Option<&ActionArgs>) {
        let Some(Modal::Review(page)) = &mut self.modal else {
            return;
        };
        if page.deciding || self.painted_review != Some(PaintedReview::Tool(page.target)) {
            return;
        }
        let Some(offer) = page
            .proposal
            .as_ref()
            .and_then(|review| review.remember.as_ref())
        else {
            return;
        };
        page.remember = Some(
            args.cloned()
                .unwrap_or_default()
                .remembered_approval(offer.max_seconds),
        );
        page.scroll = 0;
        self.painted_review = None;
    }

    pub(super) fn back_from_review(&mut self) {
        if matches!(&self.modal, Some(Modal::Restore(page)) if page.applying()) {
            return;
        }
        if let Some(Modal::Review(page)) = &mut self.modal
            && page.remember.take().is_some()
        {
            page.scroll = 0;
            self.painted_review = None;
        } else {
            self.dismiss_modal();
        }
    }

    pub(super) fn decide_review(&mut self, approved: bool) {
        let Some(Modal::Review(page)) = &mut self.modal else {
            return;
        };
        if page.deciding || self.painted_review != Some(PaintedReview::Tool(page.target)) {
            return;
        }
        page.deciding = true;
        let remember = page.remember.filter(|_| approved);
        let target = page.target;
        let parent = self.current;
        let service = SessionService::new(self.session().engine.store.clone());
        let tx = self.tx.settled.clone();
        tokio::spawn(async move {
            let result = service
                .decide_activity_review(parent, target, approved, remember)
                .await
                .map(|_| ());
            let _ = tx.send(Update::ReviewDecided(parent, target, result));
        });
    }

    pub(super) fn review_decided(
        &mut self,
        parent: Uuid,
        target: ReviewTarget,
        result: Result<()>,
    ) {
        if self.current != parent {
            return;
        }
        if let Some(activity) = self.session_mut().activity.as_mut()
            && result.is_ok()
        {
            activity.reviews.retain(|review| review.target != target);
        }
        if matches!(&self.modal, Some(Modal::Review(page)) if page.target == target) {
            self.dismiss_modal();
        }
        if let Err(error) = result {
            self.activity_notice(format!("Could not record approval decision · {error:#}"));
        }
        self.refresh_activity_now();
    }
}
