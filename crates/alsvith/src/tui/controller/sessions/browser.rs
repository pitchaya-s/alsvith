use std::{
    collections::{HashMap, HashSet},
    path::Path,
    time::Duration,
};

use alsvith_local::{config::ActionArgs, session::SessionOrganization, store::SessionFilter};

use crate::{
    safe_text,
    tui::{
        controller::{Controller, Page, Update},
        picker::{Choice, Kind, Picker, Selection},
    },
};

impl Controller {
    pub(in crate::tui::controller) fn open_session_picker(
        &mut self,
        query: &str,
        args: &ActionArgs,
    ) {
        let settings = &self.session().engine.config.settings;
        let scope = args.list_scope.unwrap_or(settings.workspace.list_scope);
        let filter = SessionFilter::new(
            self.workspace_filter(scope),
            args.archive.unwrap_or_default(),
            args.folder.as_deref(),
            args.tags.as_deref().unwrap_or_default(),
        );
        let filter = match filter {
            Ok(filter) => filter,
            Err(error) => {
                self.set_notice(safe_text(&format!("{error:#}")));
                return;
            }
        };
        let defaults = &self.session().ui.picker;
        let kind = Kind::Sessions { scope };
        let mut picker = Picker::new(
            kind,
            args.sort_by.unwrap_or(defaults.sort_by),
            defaults.placement_for(kind.context(), args.placement),
        );
        picker.query.set(query.into());
        picker.session_filter = Some(filter);
        self.set_page(Some(Page::Pick(Box::new(picker))));
        self.refresh_sessions();
    }

    pub(in crate::tui::controller) fn refresh_sessions(&mut self) {
        let Some(Page::Pick(picker)) = &self.page else {
            return;
        };
        let Kind::Sessions { scope } = picker.kind else {
            return;
        };
        let filter = picker
            .session_filter
            .clone()
            .unwrap_or_else(|| self.workspace_filter(scope).into());
        let store = self.session().engine.store.clone();
        let tx = self.tx.settled.clone();
        let request = self.next_request();
        let Some(Page::Pick(picker)) = &mut self.page else {
            return;
        };
        picker.request = request;
        picker.loading = true;
        picker.choices.clear();
        let query = picker.query.text().trim().to_owned();
        let mut unsaved = Vec::new();
        let mut activity = HashMap::new();
        let mut preferred = Vec::new();
        for view in self
            .sessions
            .values()
            .filter(|view| view.task.is_some() || !view.editor.text().is_empty())
        {
            if view.opened {
                preferred.push(view.id);
                activity.insert(view.id, view.task_status());
            } else if filter.includes_unsaved(view.engine.workspace.as_deref()) {
                unsaved.push(Choice {
                    primary: view.name.clone(),
                    detail: view.task_status(),
                    select: Selection::Session(view.id),
                });
            }
        }
        let task = tokio::spawn(async move {
            if !query.is_empty() {
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
            let result = async {
                let mut choices = Vec::new();
                let mut seen = HashSet::new();
                if !query.is_empty() {
                    for hit in store.search_in(&query, filter.clone()).await? {
                        seen.insert(hit.session_id);
                        let select = if hit.sequence > 0 {
                            Selection::SearchResult {
                                session: hit.session_id,
                                sequence: hit.sequence,
                            }
                        } else {
                            Selection::Session(hit.session_id)
                        };
                        let excerpt = if hit.excerpt == hit.title {
                            ""
                        } else {
                            &hit.excerpt
                        };
                        choices.push(Choice {
                            primary: hit.title,
                            detail: session_detail(&hit.organization, excerpt),
                            select,
                        });
                    }
                }
                let recent = store
                    .list_sessions(150, filter, preferred)
                    .await?
                    .into_iter()
                    .map(|row| {
                        let workspace = row
                            .workspace
                            .as_deref()
                            .and_then(|path| Path::new(path).file_name())
                            .and_then(|path| path.to_str())
                            .unwrap_or("Personal");
                        let status = activity
                            .remove(&row.id)
                            .unwrap_or_else(|| format!("{workspace} · {}", row.last_event_at));
                        Choice {
                            primary: row.title,
                            detail: session_detail(&row.organization, &status),
                            select: Selection::Session(row.id),
                        }
                    });
                let mut title_matches: Vec<_> = unsaved
                    .into_iter()
                    .chain(recent)
                    .filter_map(|choice| {
                        let Selection::Session(id) = choice.select else {
                            return None;
                        };
                        let score = choice.score(&query)?;
                        seen.insert(id).then_some((score, choice))
                    })
                    .collect();
                title_matches.sort_by_key(|(score, _)| *score);
                choices.extend(title_matches.into_iter().map(|(_, choice)| choice));
                Ok::<_, anyhow::Error>(choices)
            }
            .await;
            let _ = tx.send(Update::Choices(request, result, false));
        });
        picker.track_search(task.abort_handle());
    }
}

fn session_detail(details: &SessionOrganization, context: &str) -> String {
    let tags = details
        .tags
        .iter()
        .map(|tag| format!("#{tag}"))
        .collect::<Vec<_>>()
        .join(" ");
    [
        details.archived().then_some("Archived"),
        details.folder.as_deref(),
        (!tags.is_empty()).then_some(tags.as_str()),
        (!context.is_empty()).then_some(context),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ")
}
