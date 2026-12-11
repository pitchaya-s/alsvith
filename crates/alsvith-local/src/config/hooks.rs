mod scripting;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

pub use scripting::Script;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Lifecycle {
    ModelStarted,
    ModelRetryScheduled,
    ModelFallback,
    ReviewRequested,
    ToolFinished,
    RunCompleted,
    RunFailed,
    RunCancelled,
}

impl Lifecycle {
    fn name(self) -> &'static str {
        match self {
            Self::ModelStarted => "model_started",
            Self::ModelRetryScheduled => "model_retry_scheduled",
            Self::ModelFallback => "model_fallback",
            Self::ReviewRequested => "review_requested",
            Self::ToolFinished => "tool_finished",
            Self::RunCompleted => "run_completed",
            Self::RunFailed => "run_failed",
            Self::RunCancelled => "run_cancelled",
        }
    }
}

#[derive(Clone, Copy)]
pub struct Signal<'a> {
    pub event: Lifecycle,
    pub tool: &'a str,
    pub status: &'a str,
}

impl From<Lifecycle> for Signal<'_> {
    fn from(event: Lifecycle) -> Self {
        Self {
            event,
            tool: "",
            status: "",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    #[default]
    Any,
    Foreground,
    Background,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum UiEffect {
    Notice { text: String },
    Bell,
    FollowTranscript,
    Script { code: Script },
}

pub enum Intent {
    Notice(String),
    Bell,
    FollowTranscript,
}

impl UiEffect {
    pub fn evaluate(
        &self,
        signal: Signal<'_>,
        profile: &str,
        foreground: bool,
    ) -> Result<Option<Intent>> {
        Ok(match self {
            Self::Notice { text } => Some(Intent::Notice(text.clone())),
            Self::Bell => Some(Intent::Bell),
            Self::FollowTranscript => Some(Intent::FollowTranscript),
            Self::Script { code } => code.evaluate(signal, profile, foreground)?,
        })
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Hook {
    pub on: Lifecycle,
    pub profile: Option<String>,
    #[serde(default)]
    pub visibility: Visibility,
    pub effect: UiEffect,
}

impl Hook {
    pub fn matches(&self, event: Lifecycle, profile: &str, foreground: bool) -> bool {
        self.on == event
            && self.profile.as_ref().is_none_or(|name| name == profile)
            && match self.visibility {
                Visibility::Any => true,
                Visibility::Foreground => foreground,
                Visibility::Background => !foreground,
            }
    }

    pub(super) fn validate(&self) -> Result<()> {
        if let Some(profile) = self.profile.as_deref() {
            super::validate_id(profile)?;
        }
        if let UiEffect::Notice { text } = &self.effect {
            validate_notice(text)?;
        }
        Ok(())
    }
}

fn validate_notice(text: &str) -> Result<()> {
    ensure!(
        !text.trim().is_empty() && text.len() <= 200 && !text.chars().any(char::is_control),
        "a hook notice must be a single line of 1 to 200 bytes"
    );
    Ok(())
}
