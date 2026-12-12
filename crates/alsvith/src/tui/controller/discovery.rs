use std::{collections::HashSet, time::Duration};

use alsvith_local::{
    config::{OnboardingPrompt, PickerPlacement, PickerSort},
    engine::Engine,
    provider::endpoint,
};
use anyhow::Result;
use tokio_util::sync::CancellationToken;

use super::{Controller, Page, Update};
use crate::tui::{
    commands::catalog,
    picker::{Choice, Kind, Picker, Selection},
    state::first_line,
};

impl Controller {
    pub(super) fn query_changed(&mut self) {
        let Some(Page::Pick(picker)) = self.page.as_mut() else {
            return;
        };
        picker.selected = 0;
        picker.accept_after_load = false;
        picker.notice = None;
        match picker.kind {
            Kind::Sessions { .. } => self.refresh_sessions(),
            Kind::Files => self.fetch_sources(),
            Kind::Edits => self.fetch_edits(),
            Kind::Workspaces => self.refresh_workspace_picker(),
            Kind::Find => self.fetch_found(),
            _ => {}
        }
    }

    pub(super) fn open_picker(
        &mut self,
        kind: Kind,
        query: String,
        completion: Option<std::ops::Range<usize>>,
        sort_by: Option<PickerSort>,
        placement: Option<PickerPlacement>,
    ) {
        let session = self.session();
        let defaults = &session.ui.picker;
        // A completion range belongs to the draft held when the picker opened.
        let placement = if completion.is_some() {
            PickerPlacement::Fullscreen
        } else {
            defaults.placement_for(kind.context(), placement)
        };
        let sort_by = sort_by.unwrap_or(defaults.sort_by);
        let mut picker = Picker::new(kind, sort_by, placement);
        picker.query.set(query);
        picker.completion = completion;
        picker.choices =
            match kind {
                Kind::Commands => {
                    let mut commands = catalog(
                        &session.engine.config.settings,
                        session.engine.mcp_prompts(),
                        session.engine.prompt_files(),
                    );
                    if sort_by == PickerSort::Relevance {
                        commands.sort_by_key(|command| {
                            defaults
                                .command_pins
                                .iter()
                                .position(|name| name == command.name)
                                .unwrap_or(usize::MAX)
                        });
                    }
                    commands
                        .into_iter()
                        .map(|command| Choice {
                            primary: format!("/{}", command.name),
                            detail: match command.key.filter(|_| defaults.show_keys) {
                                Some(key) => format!("{} · {key}", command.label),
                                None => command.label.into(),
                            },
                            select: Selection::Command(command.name.into()),
                        })
                        .collect()
                }
                Kind::History => session
                    .editor
                    .history()
                    .map(|text| Choice {
                        primary: first_line(text),
                        detail: String::new(),
                        select: Selection::Draft(text.into()),
                    })
                    .collect(),
                Kind::Effort => super::effort::choices(&session.engine),
                Kind::Layouts => self.layout_choices(),
                Kind::Displays => self.display_choices(),
                Kind::Themes => self.theme_choices(),
                Kind::Agents {
                    scope,
                    profile_first,
                } => super::agents::choices(&session.engine, scope, profile_first),
                Kind::Profiles => session
                    .engine
                    .config
                    .settings
                    .profiles
                    .iter()
                    .map(|(name, profile)| {
                        let action = if name == &session.engine.profile {
                            "current profile"
                        } else if profile
                            .provider
                            .as_ref()
                            .is_some_and(|id| id != &session.engine.provider_id)
                        {
                            "changes provider · opens a new session"
                        } else {
                            "load into the current session"
                        };
                        Choice {
                            primary: name.clone(),
                            detail: format!("Agent {} · {action}", profile.agent),
                            select: Selection::Profile(name.clone()),
                        }
                    })
                    .collect(),
                Kind::Policies => super::approval::choices(&session.engine),
                Kind::Providers => {
                    let display = &session.ui.onboarding;
                    let connect = Choice {
                        primary: display.prompt(OnboardingPrompt::ConnectProvider).into(),
                        detail: display
                            .prompt(OnboardingPrompt::ConnectProviderDetail)
                            .into(),
                        select: Selection::ConnectProvider,
                    };
                    std::iter::once(connect)
                        .chain(session.engine.config.settings.providers.iter().map(
                            |(id, provider)| {
                                let current = id == &session.engine.provider_id;
                                let (model, marker) = if current {
                                    (session.engine.model.model_name(), " · current")
                                } else {
                                    (provider.model.as_str(), "")
                                };
                                let mut detail = format!("{model}{marker}");
                                if let Ok(destination) = endpoint(provider) {
                                    detail.push_str(" · ");
                                    detail.push_str(destination.as_str());
                                }
                                Choice {
                                    primary: id.clone(),
                                    detail,
                                    select: Selection::Provider(id.clone()),
                                }
                            },
                        ))
                        .collect()
                }
                Kind::Models => model_choices(&session.engine, Vec::new()),
                Kind::Tasks { children, scope } => self.task_choices(children, scope, &[]),
                Kind::Reviews => self.review_choices(),
                Kind::Questions => self.question_choices(),
                Kind::Workspaces => self.workspace_choices(picker.query.text()),
                Kind::Tools => self.tool_choices(),
                Kind::Mcp => self.mcp_choices(),
                _ => Vec::new(),
            };
        self.set_page(Some(Page::Pick(Box::new(picker))));
        match kind {
            Kind::Sessions { .. } => self.refresh_sessions(),
            Kind::Queue => self.refresh_queue_picker(self.current),
            Kind::Files => self.fetch_sources(),
            Kind::Models => self.fetch_models(),
            Kind::Skills => self.fetch_skills(),
            Kind::Tasks { .. } => {
                self.refresh_activity_now();
                self.refresh_scoped_tasks();
            }
            Kind::Reviews | Kind::Questions => self.refresh_activity_now(),
            Kind::Plans => self.fetch_plans(),
            Kind::Grants => self.fetch_grants(),
            Kind::Edits => self.fetch_edits(),
            Kind::Checkpoints { .. } => self.fetch_checkpoints(),
            Kind::Forks | Kind::Rewinds { .. } | Kind::Branches => self.fetch_branch_picker(),
            Kind::Timeline { .. } => self.fetch_timeline(),
            Kind::Find => self.fetch_found(),
            _ => {}
        }
    }

    fn fetch_models(&mut self) {
        let engine = self.session().engine.clone();
        let request = self.next_request();
        let Some(Page::Pick(picker)) = self.page.as_mut() else {
            return;
        };
        picker.request = request;
        picker.loading = true;
        let tx = self.tx.settled.clone();
        let job = tokio::spawn(async move {
            let result = engine
                .model
                .models()
                .await
                .map(|catalog| model_choices(&engine, catalog));
            let _ = tx.send(Update::Choices(request, result, false));
        });
        picker.track_search(job.abort_handle());
    }

    fn fetch_sources(&mut self) {
        let engine = self.session().engine.clone();
        let request = self.next_request();
        let Some(Page::Pick(picker)) = self.page.as_mut() else {
            return;
        };
        picker.request = request;
        picker.loading = true;
        picker.choices.clear();
        picker.scan_limited = false;
        let query = picker.query.text().trim().to_owned();
        let tx = self.tx.settled.clone();
        let job = tokio::spawn(async move {
            let cancel = CancellationToken::new();
            let _cancel_on_drop = cancel.clone().drop_guard();
            if !query.is_empty() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let mut scan_limited = false;
            let result = engine.workspace_sources(query, cancel).await.map(|found| {
                scan_limited = found.scan_limited;
                found
                    .paths
                    .into_iter()
                    .map(|path| Choice {
                        primary: path.display().to_string(),
                        detail: "workspace source".into(),
                        select: Selection::Attachment(path),
                    })
                    .collect()
            });
            let _ = tx.send(Update::Choices(request, result, scan_limited));
        });
        picker.track_search(job.abort_handle());
    }

    pub(super) fn apply_picker_choices(
        &mut self,
        request: u64,
        result: Result<Vec<Choice>>,
        scan_limited: bool,
    ) {
        let Some(Page::Pick(picker)) = self.page.as_mut() else {
            return;
        };
        if picker.request != request {
            return;
        }
        picker.loading = false;
        let accept = std::mem::take(&mut picker.accept_after_load);
        match result {
            Ok(choices) => {
                if picker.kind == Kind::Edits {
                    picker.replace_activity_choices(choices);
                } else {
                    picker.choices = choices;
                    picker.selected = 0;
                }
                picker.scan_limited = scan_limited;
                if accept && !scan_limited && picker.choices.len() == 1 {
                    let choice = picker.choices[0].select.clone();
                    let completion = picker.completion.clone();
                    self.dismiss();
                    self.choose(choice, completion);
                }
            }
            Err(error) if picker.kind == Kind::Edits => {
                picker.notice = Some(crate::safe_text(&format!(
                    "Could not load saved edits · {error:#}"
                )));
            }
            Err(error) if picker.kind == Kind::Models => {
                self.set_notice(crate::safe_text(&format!(
                    "Model catalog unavailable · {error:#}"
                )));
            }
            Err(error) => {
                self.set_page(None);
                self.set_notice(crate::safe_text(&format!("{error:#}")));
            }
        }
    }
}

fn model_choices(engine: &Engine, catalog: Vec<(String, String, Option<usize>)>) -> Vec<Choice> {
    let provider = &engine.provider_id;
    let configured = &engine.config.settings.providers[provider];
    let active = engine.model.model_name();
    let mut choices = vec![Choice {
        primary: active.into(),
        detail: format!(
            "{provider} · current · {} context",
            engine.model.context_window()
        ),
        select: Selection::Model {
            id: active.into(),
            window: None,
        },
    }];
    if configured.model != active {
        choices.push(Choice {
            primary: configured.model.clone(),
            detail: format!("{provider} · configured · {} context", configured.window()),
            select: Selection::Model {
                id: configured.model.clone(),
                window: None,
            },
        });
    }
    let mut seen = HashSet::from([active.to_owned(), configured.model.clone()]);
    choices.extend(catalog.into_iter().filter_map(|(id, name, window)| {
        if !seen.insert(id.clone()) {
            return None;
        }
        let mut detail = if id == name {
            provider.clone()
        } else {
            format!("{id} · {provider}")
        };
        if let Some(window) = window {
            detail.push_str(&format!(" · {window} context"));
        }
        Some(Choice {
            primary: name,
            detail,
            select: Selection::Model { id, window },
        })
    }));
    choices
}
