use std::{ops::Range, path::PathBuf};

use alsvith_core::ReasoningEffort;
use alsvith_local::session::ArchiveView;
use alsvith_local::session::TurnReceipt;
use alsvith_local::store::SessionFilter;
use alsvith_local::{
    config::{
        AgentScope, ConversationList, Direction, Keys, ListScope, PickerContext, PickerPlacement,
        PickerSort, TaskChildren,
    },
    matching::fuzzy_score,
    service::WorkspaceTask,
    store::{ConversationTarget, SavedEdit},
};
use alsvith_protocol::{ApprovalGrant, QuestionTarget, ReviewTarget, TaskTarget};
use tokio::task::AbortHandle;
use uuid::Uuid;

use super::{composer::Editor, keys::key_for_picker};

const NO_SELECTION: usize = usize::MAX;
pub(super) const QUERY_LIMIT: usize = 240;

#[derive(Clone)]
pub(super) enum Selection {
    Command(String),
    Session(Uuid),
    Fork(i64),
    Rewind {
        before: i64,
        conversation: bool,
        stage_prompt: bool,
    },
    Conversation(ConversationTarget),
    SearchResult {
        session: Uuid,
        sequence: i64,
    },
    /// A message of the conversation on screen.
    Message(i64),
    Draft(String),
    Task(Uuid),
    ActivityTask(TaskTarget),
    ObserveTask(TaskTarget),
    Review(ReviewTarget),
    Grant(ApprovalGrant),
    Edit(SavedEdit),
    Checkpoint(Uuid),
    Question(QuestionTarget),
    Plan(Uuid),
    RunQueue,
    RecoverRequest(TurnReceipt),
    RetrySave,
    Request(TurnReceipt),
    Profile(String),
    Agent {
        name: String,
        in_profile: bool,
    },
    Policy(String),
    Effort(ReasoningEffort),
    Layout(Option<String>),
    Display(Option<String>),
    Theme(Option<String>),
    Provider(String),
    ConnectProvider,
    Model {
        id: String,
        window: Option<usize>,
    },
    Attachment(PathBuf),
    Workspace {
        path: Option<PathBuf>,
        share: bool,
    },
    Tool(String),
    McpServer(String),
    Skill {
        selector: String,
        path: PathBuf,
        enabled: bool,
    },
    SkillGroup {
        name: String,
        enabled: bool,
    },
}

impl Selection {
    fn same_activity(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Task(left), Self::Task(right)) => left == right,
            (Self::ActivityTask(left), Self::ActivityTask(right)) => left == right,
            (Self::ObserveTask(left), Self::ObserveTask(right)) => left == right,
            (Self::Review(left), Self::Review(right)) => left == right,
            (Self::Edit(left), Self::Edit(right)) => left.id == right.id,
            (Self::Question(left), Self::Question(right)) => left == right,
            (Self::Plan(left), Self::Plan(right)) => left == right,
            _ => false,
        }
    }
}

pub(super) struct Choice {
    pub primary: String,
    pub detail: String,
    pub select: Selection,
}

impl Choice {
    pub(super) fn score(&self, query: &str) -> Option<usize> {
        if let Selection::Edit(edit) = &self.select {
            return edit.search_score(query);
        }
        fuzzy_score(&self.primary, query)
            .or_else(|| fuzzy_score(&self.detail, query).map(|score| score + 10_000))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Commands,
    Sessions {
        scope: ListScope,
    },
    History,
    Forks,
    Rewinds {
        conversation: bool,
        stage_prompt: bool,
    },
    Timeline {
        list: ConversationList,
        stage_prompt: bool,
    },
    Branches,
    Tasks {
        children: TaskChildren,
        scope: ListScope,
    },
    Reviews,
    Grants,
    Edits,
    Checkpoints {
        prune: bool,
    },
    Questions,
    Plans,
    Queue,
    Providers,
    Models,
    Effort,
    Layouts,
    Displays,
    Themes,
    Profiles,
    Agents {
        scope: AgentScope,
        profile_first: bool,
    },
    Policies,
    Files,
    Workspaces,
    Tools,
    Mcp,
    Skills,
    Find,
}

impl Kind {
    pub(super) fn context(self) -> PickerContext {
        match self {
            Self::Commands => PickerContext::Commands,
            Self::Sessions { .. } => PickerContext::Sessions,
            Self::History => PickerContext::History,
            Self::Forks => PickerContext::Forks,
            Self::Rewinds { .. } => PickerContext::Rewinds,
            Self::Timeline { .. } => PickerContext::Timeline,
            Self::Branches => PickerContext::Branches,
            Self::Tasks { .. } => PickerContext::Tasks,
            Self::Reviews => PickerContext::Reviews,
            Self::Grants => PickerContext::Grants,
            Self::Edits => PickerContext::Edits,
            Self::Checkpoints { .. } => PickerContext::Checkpoints,
            Self::Questions => PickerContext::Questions,
            Self::Plans => PickerContext::Plans,
            Self::Queue => PickerContext::Queue,
            Self::Providers => PickerContext::Providers,
            Self::Models => PickerContext::Models,
            Self::Effort => PickerContext::Effort,
            Self::Layouts => PickerContext::Layouts,
            Self::Displays => PickerContext::Displays,
            Self::Themes => PickerContext::Themes,
            Self::Profiles => PickerContext::Profiles,
            Self::Agents { .. } => PickerContext::Agents,
            Self::Policies => PickerContext::Policies,
            Self::Files => PickerContext::Files,
            Self::Workspaces => PickerContext::Workspaces,
            Self::Tools => PickerContext::Tools,
            Self::Mcp => PickerContext::Mcp,
            Self::Skills => PickerContext::Skills,
            Self::Find => PickerContext::Find,
        }
    }
}

pub(super) struct Picker {
    pub kind: Kind,
    pub placement: PickerPlacement,
    sort_by: PickerSort,
    pub query: Editor,
    pub choices: Vec<Choice>,
    pub selected: usize,
    pub loading: bool,
    pub notice: Option<String>,
    pub scoped_tasks: Vec<WorkspaceTask>,
    pub scoped_tasks_pending: bool,
    pub accept_after_load: bool,
    pub session_filter: Option<SessionFilter>,
    pub scan_limited: bool,
    pub request: u64,
    pub completion: Option<Range<usize>>,
    search: Option<AbortHandle>,
}

impl Picker {
    pub(super) fn new(kind: Kind, sort_by: PickerSort, placement: PickerPlacement) -> Self {
        Self {
            kind,
            placement,
            sort_by,
            query: Editor::default(),
            choices: Vec::new(),
            selected: 0,
            loading: false,
            notice: None,
            scoped_tasks: Vec::new(),
            scoped_tasks_pending: false,
            accept_after_load: false,
            session_filter: None,
            scan_limited: false,
            request: 0,
            completion: None,
            search: None,
        }
    }

    pub(super) fn title(&self) -> &'static str {
        match self.kind {
            Kind::Commands => "Commands",
            Kind::Sessions { .. }
                if self
                    .session_filter
                    .as_ref()
                    .is_some_and(|scope| scope.archive() == ArchiveView::Archived) =>
            {
                "Archived conversations"
            }
            Kind::Sessions { .. } => "Sessions",
            Kind::History => "Prompt history",
            Kind::Forks => "Fork from a turn",
            Kind::Rewinds {
                conversation: true, ..
            } => "Rewind conversation and workspace",
            Kind::Rewinds { .. } => "Rewind workspace to a turn",
            Kind::Timeline {
                list: ConversationList::Turns,
                ..
            } => "Rewind conversation",
            Kind::Timeline {
                list: ConversationList::Saved,
                ..
            } => "Saved conversation views",
            Kind::Branches => "Conversation branches",
            Kind::Tasks { .. } => "Tasks",
            Kind::Reviews => "Pending approvals",
            Kind::Grants => "Saved approvals",
            Kind::Edits => "Saved workspace edits",
            Kind::Checkpoints { .. } => "Workspace checkpoints",
            Kind::Questions => "Pending questions",
            Kind::Plans => "Saved plans",
            Kind::Queue => "Session queue",
            Kind::Providers => "Providers",
            Kind::Models => "Models",
            Kind::Effort => "Reasoning effort",
            Kind::Layouts => "Terminal layouts",
            Kind::Displays => "Display presets",
            Kind::Themes => "Color themes",
            Kind::Profiles => "Profiles",
            Kind::Agents {
                scope: AgentScope::Profile,
                ..
            } => "Profile agents",
            Kind::Agents {
                scope: AgentScope::Outside,
                ..
            } => "Agents outside this profile",
            Kind::Agents {
                profile_first: true,
                ..
            } => "Agents",
            Kind::Agents { .. } => "All agents",
            Kind::Policies => "Approval policies",
            Kind::Files => "Attach a source",
            Kind::Workspaces => "Workspace",
            Kind::Tools => "Tools",
            Kind::Mcp => "MCP servers",
            Kind::Skills => "Skills",
            Kind::Find => "Find in this conversation",
        }
    }

    pub(super) fn visible_notice(&self) -> Option<&str> {
        self.notice.as_deref().or_else(|| {
            matches!(self.kind, Kind::Checkpoints { prune: true })
                .then_some("Includes additional files for removal")
        })
    }

    pub(super) fn hint(&self, keys: &Keys) -> String {
        let (accept, guidance, extra): (&str, Option<&str>, &[(&str, &str)]) = match self.kind {
            Kind::Tasks { .. } => ("inspect", None, &[("picker.cancel", "cancel task")]),
            Kind::Reviews => ("review", None, &[]),
            Kind::Grants => ("inspect", None, &[("picker.cancel", "revoke")]),
            Kind::Edits if self.scan_limited => (
                "inspect",
                Some("More edits match · refine your search"),
                &[],
            ),
            Kind::Edits => ("inspect", None, &[]),
            Kind::Checkpoints { prune } => (
                "preview restore",
                None,
                &[(
                    "picker.toggle",
                    if prune {
                        "keep additional files"
                    } else {
                        "include removals"
                    },
                )],
            ),
            Kind::Forks => ("fork", None, &[]),
            Kind::Rewinds { .. } => ("preview restore", None, &[]),
            Kind::Timeline { .. } => ("preview history", None, &[]),
            Kind::Questions => ("answer", None, &[]),
            Kind::Plans => ("inspect", None, &[]),
            Kind::Queue => ("choose", None, &[("picker.cancel", "withdraw")]),
            Kind::Files if self.scan_limited => {
                ("attach", Some("Workspace scan limit reached"), &[])
            }
            Kind::Files => ("attach", Some("Search workspace paths"), &[]),
            Kind::Find if self.scan_limited => {
                ("show", Some("More messages match · add words"), &[])
            }
            Kind::Find => ("show", None, &[]),
            Kind::Sessions { .. } | Kind::Branches => {
                ("open", None, &[("picker.organize", "details")])
            }
            Kind::Providers => ("switch or connect", None, &[]),
            Kind::Profiles => ("load profile", None, &[]),
            Kind::Agents { .. } => ("select agent", None, &[]),
            Kind::Policies => ("apply policy", None, &[]),
            Kind::Models => ("select", Some("Starts a fresh session"), &[]),
            Kind::Effort => ("apply to new turns", None, &[]),
            Kind::Workspaces => ("choose", None, &[("picker.clear_query", "clear path")]),
            Kind::Tools => ("inspect", None, &[("picker.toggle", "toggle")]),
            Kind::Mcp => (
                "inspect",
                None,
                &[
                    ("picker.toggle", "toggle"),
                    ("picker.edit", "edit"),
                    ("picker.reconnect", "reconnect"),
                ],
            ),
            Kind::Skills => (
                "prepare",
                None,
                &[("picker.toggle", "toggle"), ("picker.edit", "edit")],
            ),
            _ => (
                "choose",
                self.query.text().is_empty().then_some("Type to filter"),
                &[],
            ),
        };
        let context = self.kind.context();
        let movement = [Direction::Previous, Direction::Next]
            .into_iter()
            .filter_map(|direction| {
                key_for_picker(keys, context, |binding| {
                    let args = binding.args();
                    binding.action() == "picker.move"
                        && args.and_then(|args| args.direction).unwrap_or_default() == direction
                        && args
                            .and_then(|args| args.steps)
                            .is_none_or(|steps| steps.get() == 1)
                })
            })
            .collect::<Vec<_>>()
            .join("/");
        // Keep the primary action and escape route at the ends. The legend
        // preserves those before less important hints on a small screen.
        let shortcut = |action, label| {
            key_for_picker(keys, context, |binding| binding.action() == action)
                .map(|key| format!("{key} {label}"))
        };
        let mut hints = Vec::new();
        hints.extend(shortcut("picker.accept", accept));
        for &(action, label) in extra {
            hints.extend(shortcut(action, label));
        }
        if !self.query.text().is_empty() && self.kind != Kind::Workspaces {
            hints.extend(shortcut("picker.clear_query", "clear"));
        }
        if !movement.is_empty() {
            hints.push(format!("{movement} move"));
        }
        hints.extend(guidance.map(str::to_owned));
        hints.extend(shortcut("picker.dismiss", "back"));
        hints.join(" · ")
    }

    pub(super) fn filtered(&self) -> Vec<&Choice> {
        let prefiltered = matches!(
            self.kind,
            Kind::Sessions { .. } | Kind::Files | Kind::Workspaces | Kind::Find
        );
        if prefiltered && self.sort_by != PickerSort::Name {
            return self.choices.iter().collect();
        }
        let group = |choice: &Choice| {
            matches!(
                self.kind,
                Kind::Agents {
                    profile_first: true,
                    ..
                }
            ) && matches!(
                choice.select,
                Selection::Agent {
                    in_profile: false,
                    ..
                }
            )
        };
        let mut scores: Vec<_> = self
            .choices
            .iter()
            .filter_map(|choice| {
                let score = if prefiltered {
                    Some(0)
                } else {
                    choice.score(self.query.text())
                }?;
                Some((score, choice))
            })
            .collect();
        match self.sort_by {
            PickerSort::Relevance => scores.sort_by_key(|(score, choice)| (group(choice), *score)),
            PickerSort::Name => scores
                .sort_by_cached_key(|(_, choice)| (group(choice), choice.primary.to_lowercase())),
            PickerSort::SourceOrder => {}
        }
        scores.into_iter().map(|(_, choice)| choice).collect()
    }

    pub(super) fn chosen(&self) -> Option<&Choice> {
        self.filtered().get(self.selected).copied()
    }

    pub(super) fn replace_activity_choices(&mut self, choices: Vec<Choice>) {
        let chosen = self.chosen().map(|choice| choice.select.clone());
        self.choices = choices;
        if let Some(chosen) = chosen {
            let filtered = self.filtered();
            self.selected = filtered
                .iter()
                .position(|choice| choice.select.same_activity(&chosen))
                .unwrap_or(NO_SELECTION);
        }
    }

    pub(super) fn step(&mut self, direction: isize) {
        self.selected = self
            .selected
            .saturating_add_signed(direction)
            .min(self.filtered().len().saturating_sub(1));
    }

    pub(super) fn track_search(&mut self, task: AbortHandle) {
        if let Some(prior) = self.search.replace(task) {
            prior.abort();
        }
    }
}

impl Drop for Picker {
    fn drop(&mut self) {
        if let Some(search) = &self.search {
            search.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_matches_rank_before_fuzzy_matches() {
        assert!(
            fuzzy_score("model", "mod").unwrap() < fuzzy_score("move old data", "mod").unwrap()
        );
        assert_eq!(fuzzy_score("model", "zzz"), None);
    }
}
