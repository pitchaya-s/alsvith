use std::{fmt, future::Future};

use alsvith_local::config::{OnboardingPrompt, OnboardingSettings};
use anyhow::{Context, Result, ensure};

pub(crate) struct Choice {
    pub label: String,
    pub detail: String,
}

impl Choice {
    pub(crate) fn new(label: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            detail: detail.into(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Cancelled;

impl fmt::Display for Cancelled {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("provider setup cancelled")
    }
}

impl std::error::Error for Cancelled {}

pub(crate) trait Dialog {
    fn presentation(&self) -> &OnboardingSettings {
        OnboardingSettings::bundled()
    }

    fn prompt(&self, key: OnboardingPrompt) -> String {
        self.presentation().prompt(key).to_owned()
    }

    fn browse_models(&self) -> bool {
        true
    }

    async fn choose(&mut self, title: &str, choices: &[Choice], selected: usize) -> Result<usize>;
    async fn text(&mut self, title: &str, default: Option<&str>, secret: bool) -> Result<String>;
    async fn wait<T>(
        &mut self,
        title: &str,
        detail: &str,
        future: impl Future<Output = Result<T>>,
    ) -> Result<T>;
}

pub(crate) struct Console;

impl Dialog for Console {
    fn browse_models(&self) -> bool {
        false
    }

    async fn choose(&mut self, title: &str, choices: &[Choice], selected: usize) -> Result<usize> {
        ensure!(selected < choices.len(), "there are no selectable options");
        for (index, choice) in choices.iter().enumerate() {
            eprintln!(
                "  {}  {}  {}",
                index + 1,
                crate::safe_text(&choice.label),
                crate::safe_text(&choice.detail)
            );
        }
        let answer = super::ask(&format!("{title} [{}]", selected + 1))?;
        if answer.is_empty() {
            return Ok(selected);
        }
        if let Ok(number) = answer.parse::<usize>() {
            return number
                .checked_sub(1)
                .filter(|index| *index < choices.len())
                .context("unknown selection");
        }
        let answer = answer.to_lowercase();
        let mut matched = choices
            .iter()
            .enumerate()
            .filter(|(_, choice)| choice.label.to_lowercase().starts_with(&answer));
        let (index, _) = matched.next().context("unknown selection")?;
        ensure!(
            matched.next().is_none(),
            "selection is ambiguous. Enter its number"
        );
        Ok(index)
    }

    async fn text(&mut self, title: &str, default: Option<&str>, secret: bool) -> Result<String> {
        if secret {
            return rpassword::prompt_password(format!("{title} (hidden): ")).map_err(Into::into);
        }
        let answer = match default {
            Some(default) => super::ask(&format!("{title} [{default}]"))?,
            None => super::ask(title)?,
        };
        Ok(if answer.is_empty() {
            default.unwrap_or_default().into()
        } else {
            answer
        })
    }

    async fn wait<T>(
        &mut self,
        title: &str,
        detail: &str,
        future: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        eprintln!("{}", crate::safe_text(title));
        if !detail.is_empty() {
            eprintln!("{}", crate::safe_text(detail));
        }
        tokio::select! {
            result = future => result,
            _ = tokio::signal::ctrl_c() => Err(Cancelled.into()),
        }
    }
}
