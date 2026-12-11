use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU32,
};

use alsvith_core::{Budget, Usd};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::Profile;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DelegationPolicy {
    pub profiles: BTreeSet<String>,
    pub max_children: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_parallel_children: Option<NonZeroU32>,
    #[serde(skip_serializing_if = "DelegationIsolation::is_read_only")]
    pub isolation: DelegationIsolation,
    pub child_budget: ChildBudget,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DelegationIsolation {
    #[default]
    ReadOnly,
    Worktree,
}

impl DelegationIsolation {
    fn is_read_only(&self) -> bool {
        *self == Self::ReadOnly
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChildBudget {
    pub steps: u32,
    pub tool_calls: u32,
    pub wall_seconds: u64,
    pub output_tokens: u32,
    pub model_retries: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<Usd>,
}

impl Default for ChildBudget {
    fn default() -> Self {
        Self {
            steps: 4,
            tool_calls: 4,
            wall_seconds: 45,
            output_tokens: 512,
            model_retries: 0,
            total_tokens: None,
            cost_usd: None,
        }
    }
}

impl ChildBudget {
    fn budget(self, parent: Budget) -> Budget {
        Budget {
            steps: self.steps,
            tool_calls: self.tool_calls,
            wall_seconds: self.wall_seconds,
            output_tokens: self.output_tokens,
            model_retries: self.model_retries,
            total_tokens: self.total_tokens,
            cost_usd: self.cost_usd,
            ..parent
        }
    }
}

impl Default for DelegationPolicy {
    fn default() -> Self {
        Self {
            profiles: BTreeSet::new(),
            max_children: 1,
            max_parallel_children: None,
            isolation: DelegationIsolation::default(),
            child_budget: ChildBudget::default(),
        }
    }
}

impl DelegationPolicy {
    pub(crate) fn parallel_limit(&self) -> u32 {
        self.max_parallel_children
            .map_or(self.max_children, NonZeroU32::get)
    }

    pub(super) fn validate(
        &self,
        profiles: &BTreeMap<String, Profile>,
        budget: Budget,
        window: usize,
    ) -> Result<()> {
        ensure!(
            (1..=4).contains(&self.max_children) && (1..=16).contains(&self.profiles.len()),
            "delegation requires 1 to 16 permitted profiles and 1 to 4 children"
        );
        ensure!(
            self.parallel_limit() <= self.max_children,
            "delegation.max_parallel_children cannot exceed max_children"
        );
        for profile in &self.profiles {
            ensure!(
                profiles.contains_key(profile),
                "delegation profile {profile:?} does not exist"
            );
        }
        self.child_budget.budget(budget).validate(window)?;
        self.reserve(budget)?;
        Ok(())
    }

    pub(crate) fn reserve(&self, parent: Budget) -> Result<(Budget, Budget)> {
        let mut child = self.child_budget.budget(parent).constrained_by(parent);
        let steps = self.max_children * child.steps;
        let calls = self.max_children * child.tool_calls;
        let retries = self.max_children * child.model_retries;
        ensure!(
            steps <= parent.steps.saturating_sub(2)
                && calls + self.max_children <= parent.tool_calls
                && retries <= parent.model_retries,
            "child reservations leave too little room for the parent. Reduce the child budget or max_children"
        );
        let (parent_tokens, child_tokens) = split_limit(
            parent.total_tokens,
            self.child_budget.total_tokens,
            self.max_children,
        )?;
        ensure!(
            parent_tokens != Some(0) && child_tokens != Some(0),
            "the token limit must leave a positive allowance for the parent and each child"
        );
        let (parent_cost, child_cost) = split_limit(
            parent.cost_usd.map(Usd::micros),
            self.child_budget.cost_usd.map(Usd::micros),
            self.max_children,
        )?;
        child.total_tokens = child_tokens;
        child.cost_usd = child_cost.map(Usd::from_micros);
        Ok((
            Budget {
                steps: parent.steps - steps,
                tool_calls: parent.tool_calls - calls,
                model_retries: parent.model_retries - retries,
                total_tokens: parent_tokens,
                cost_usd: parent_cost.map(Usd::from_micros),
                ..parent
            },
            child,
        ))
    }
}

fn split_limit(
    total: Option<u64>,
    per_child: Option<u64>,
    children: u32,
) -> Result<(Option<u64>, Option<u64>)> {
    let Some(total) = total else {
        return Ok((None, per_child));
    };
    let count = u64::from(children);
    let share = per_child.unwrap_or(total / (count + 1));
    let remaining = share
        .checked_mul(count)
        .and_then(|reserved| total.checked_sub(reserved))
        .context("child reservations exceed the parent allowance")?;
    Ok((Some(remaining), Some(share)))
}
