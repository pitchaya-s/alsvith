mod event;
mod file;

use std::collections::BTreeMap;

use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use croner::{
    Cron,
    errors::CronError,
    parser::{CronParser, Year},
};
use serde::{Deserialize, Serialize};

use super::{Workflow, WorkflowPlan, workflow::InputValue};

pub use event::EventTrigger;
pub use file::{FileChange, FileTrigger};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    pub workflow: String,
    #[serde(default)]
    pub inputs: BTreeMap<String, InputValue>,
    pub trigger: Trigger,
    #[serde(default)]
    pub missed: Missed,
    #[serde(default = "grace_seconds")]
    pub grace_seconds: u32,
    #[serde(default)]
    pub overlap: Overlap,
    pub max_runs: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Trigger {
    Once {
        at: String,
    },
    Interval {
        seconds: u32,
        start_at: Option<String>,
    },
    Cron {
        expression: String,
        #[serde(default = "utc")]
        timezone: String,
    },
    FileChange(FileTrigger),
    Event(EventTrigger),
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Missed {
    #[default]
    Latest,
    Skip,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Overlap {
    #[default]
    Skip,
    Allow,
}

fn utc() -> String {
    "UTC".into()
}

fn grace_seconds() -> u32 {
    60
}

impl Schedule {
    pub(super) fn validate(&self, workflows: &BTreeMap<String, Workflow>) -> Result<()> {
        ensure!(self.max_runs != Some(0), "max_runs must be positive");
        match &self.trigger {
            Trigger::Event(event) => event.validate()?,
            Trigger::FileChange(file) => file.validate()?,
            trigger => {
                trigger.timing()?;
            }
        }
        self.plan(workflows)?;
        Ok(())
    }

    pub(crate) fn plan(&self, workflows: &BTreeMap<String, Workflow>) -> Result<WorkflowPlan> {
        workflows
            .get(&self.workflow)
            .with_context(|| format!("unknown workflow {:?}", self.workflow))?
            .plan_bound(&self.workflow, &self.inputs)
    }
}

pub(crate) enum Timing {
    Once(i64),
    Interval { step: i64, first: Option<i64> },
    Cron { cron: Box<Cron>, timezone: Tz },
}

#[derive(Debug, PartialEq)]
pub(crate) struct Due {
    pub latest: i64,
    pub next: Option<i64>,
    pub coalesced_since: Option<i64>,
}

impl Trigger {
    pub(crate) fn first_due(&self, now_ms: i64) -> Result<Option<i64>> {
        match self {
            Self::Event(_) => Ok(None),
            Self::FileChange(file) => file.next_poll(now_ms).map(Some),
            trigger => trigger.timing()?.first(now_ms).map(Some),
        }
    }

    pub(crate) fn timing(&self) -> Result<Timing> {
        match self {
            Self::Once { at } => Ok(Timing::Once(parse_at(at)?)),
            Self::Interval { seconds, start_at } => {
                ensure!(*seconds > 0, "an interval must be at least one second");
                Ok(Timing::Interval {
                    step: i64::from(*seconds) * 1_000,
                    first: start_at.as_deref().map(parse_at).transpose()?,
                })
            }
            Self::Cron {
                expression,
                timezone,
            } => {
                ensure!(expression.len() <= 256, "cron expression exceeds 256 bytes");
                let timezone = timezone
                    .parse()
                    .map_err(|_| anyhow::anyhow!("unknown IANA time zone {timezone:?}"))?;
                let cron = CronParser::builder()
                    .year(Year::Disallowed)
                    .build()
                    .parse(expression)
                    .context("invalid cron expression")?;
                Ok(Timing::Cron {
                    cron: Box::new(cron),
                    timezone,
                })
            }
            Self::FileChange(_) => bail!("a file trigger uses observations to determine launches"),
            Self::Event(_) => {
                bail!("an event trigger uses committed signals to determine launches")
            }
        }
    }
}

impl Timing {
    pub(crate) fn first(&self, now: i64) -> Result<i64> {
        match self {
            Self::Once(at) => Ok(*at),
            Self::Interval { step, first } => match first {
                Some(at) => Ok(*at),
                None => now.checked_add(*step).context("interval is out of range"),
            },
            Self::Cron { cron, timezone } => match_in_zone(cron, *timezone, now, false)?
                .context("no future occurrence matches this cron expression"),
        }
    }

    pub(crate) fn due(&self, pending: i64, now: i64) -> Result<Due> {
        ensure!(pending <= now, "schedule is not due yet");
        let (latest, next) = match self {
            Self::Once(at) => (*at, None),
            Self::Interval { step, .. } => {
                let latest = now - (now - pending) % step;
                (latest, latest.checked_add(*step))
            }
            Self::Cron { cron, timezone } => (
                match_in_zone(cron, *timezone, now, true)?
                    .filter(|latest| *latest >= pending)
                    .context("cannot find the due cron occurrence")?,
                match_in_zone(cron, *timezone, now, false)?,
            ),
        };
        Ok(Due {
            latest,
            next,
            coalesced_since: (latest > pending).then_some(pending),
        })
    }
}

fn match_in_zone(cron: &Cron, timezone: Tz, now: i64, previous: bool) -> Result<Option<i64>> {
    let reference = DateTime::<Utc>::from_timestamp(now.div_euclid(1_000), 0)
        .context("cron time is out of range")?
        .with_timezone(&timezone);
    let matched = if previous {
        cron.find_previous_occurrence(&reference, true)
    } else {
        cron.find_next_occurrence(&reference, false)
    };
    match matched {
        Ok(date) => Ok(Some(date.timestamp_millis())),
        Err(CronError::TimeSearchLimitExceeded) => Ok(None),
        Err(err) => Err(err).context("evaluate cron schedule"),
    }
}

fn parse_at(at: &str) -> Result<i64> {
    ensure!(at.len() <= 40, "schedule timestamp exceeds 40 bytes");
    let date = DateTime::parse_from_rfc3339(at)
        .with_context(|| format!("use an RFC 3339 timestamp with an offset for {at:?}"))?;
    ensure!(
        date.timestamp_millis() >= 0,
        "schedule timestamps must be at or after the Unix epoch"
    );
    Ok(date.timestamp_millis())
}

pub fn display_time(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .map(|date| date.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_else(|| format!("{ms} ms since epoch"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_cron_keeps_wall_time_with_a_single_fall_occurrence() -> Result<()> {
        let timing = Trigger::Cron {
            expression: "30 1 * * *".into(),
            timezone: "America/New_York".into(),
        }
        .timing()?;
        let before = parse_at("2026-11-01T05:29:59Z")?;
        let first = timing.first(before)?;
        let due = timing.due(first, parse_at("2026-11-01T06:30:00Z")?)?;
        assert_eq!(first, parse_at("2026-11-01T05:30:00Z")?);
        assert_eq!(due.latest, first);
        assert_eq!(due.next, Some(parse_at("2026-11-02T06:30:00Z")?));
        assert_eq!(due.coalesced_since, None);
        Ok(())
    }

    #[test]
    fn interval_coalesces_downtime_without_shifting_its_anchor() -> Result<()> {
        let timing = Trigger::Interval {
            seconds: 3,
            start_at: None,
        }
        .timing()?;
        let first = timing.first(100)?;
        assert_eq!(first, 3_100);
        assert_eq!(
            timing.due(first, 37_500)?,
            Due {
                latest: 36_100,
                next: Some(39_100),
                coalesced_since: Some(3_100),
            }
        );
        Ok(())
    }
}
