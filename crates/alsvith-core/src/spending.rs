use std::{collections::HashMap, fmt};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Event, EventBody, Usage};

const MILLION: u64 = 1_000_000;
const MAX_MICROS: u64 = 1_000_000_000_000_000;

/// US dollars with microdollar precision. Configuration and event JSON use dollars.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd, Deserialize, Serialize)]
#[serde(try_from = "f64", into = "f64")]
pub struct Usd(u64);

impl Usd {
    pub fn from_micros(micros: u64) -> Self {
        Self(micros.min(MAX_MICROS))
    }

    pub fn micros(self) -> u64 {
        self.0
    }

    fn add(self, other: Self) -> Self {
        Self::from_micros(self.0.saturating_add(other.0))
    }
}

impl TryFrom<f64> for Usd {
    type Error = &'static str;

    fn try_from(dollars: f64) -> Result<Self, Self::Error> {
        let scaled = dollars * MILLION as f64;
        if !(0.0..=MAX_MICROS as f64).contains(&scaled)
            || (scaled.round() - scaled).abs() > (scaled * f64::EPSILON).max(0.000_001)
        {
            return Err("expected nonnegative US dollars with up to six decimal places");
        }
        Ok(Self(scaled.round() as u64))
    }
}

impl From<Usd> for f64 {
    fn from(amount: Usd) -> Self {
        amount.0 as f64 / MILLION as f64
    }
}

impl fmt::Display for Usd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let decimal = format!("{}.{:06}", self.0 / MILLION, self.0 % MILLION);
        f.write_str(decimal.trim_end_matches('0').trim_end_matches('.'))
    }
}

/// Prices for one million tokens of each kind.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TokenPrices {
    pub input: Usd,
    pub output: Usd,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<Usd>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<Usd>,
}

impl TokenPrices {
    pub fn cost(self, usage: &Usage) -> Usd {
        let read = usage.cache_read_tokens.min(usage.input_tokens);
        let write = usage.cache_write_tokens.min(usage.input_tokens - read);
        self.calculate(
            usage.input_tokens - read - write,
            usage.output_tokens,
            read,
            write,
            self.input,
        )
    }

    pub(crate) fn estimate(self, input: u64, output: u64) -> Usd {
        let input_rate = self
            .input
            .max(self.cache_read.unwrap_or(self.input))
            .max(self.cache_write.unwrap_or(self.input));
        self.calculate(input, output, 0, 0, input_rate)
    }

    fn calculate(self, input: u64, output: u64, read: u64, write: u64, input_rate: Usd) -> Usd {
        let priced = [
            (input, input_rate),
            (output, self.output),
            (read, self.cache_read.unwrap_or(self.input)),
            (write, self.cache_write.unwrap_or(self.input)),
        ];
        let micros: u128 = priced
            .into_iter()
            .map(|(tokens, price)| u128::from(tokens) * u128::from(price.micros()))
            .sum();
        Usd::from_micros(
            micros
                .div_ceil(u128::from(MILLION))
                .min(u128::from(MAX_MICROS)) as u64,
        )
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct ModelSpend {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<Usd>,
}

impl ModelSpend {
    pub fn total_tokens(self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }

    pub fn combined(self, other: Self) -> Self {
        Self {
            input_tokens: self.input_tokens.saturating_add(other.input_tokens),
            output_tokens: self.output_tokens.saturating_add(other.output_tokens),
            cost_usd: match (self.cost_usd, other.cost_usd) {
                (Some(left), Some(right)) => Some(left.add(right)),
                (left, right) => left.or(right),
            },
        }
    }
}

/// Projects durable provider requests into usage, preserving unsettled reservations.
#[derive(Default)]
pub struct SpendingHistory {
    reservations: HashMap<Uuid, (Uuid, ModelSpend)>,
    reported: ModelSpend,
    reserved: ModelSpend,
    completed: u64,
    unpriced: u64,
}

#[derive(Debug, Serialize)]
pub struct SpendingSummary {
    pub reported: ModelSpend,
    pub reserved: ModelSpend,
    pub unsettled: ModelSpend,
    pub requests: u64,
    pub unsettled_requests: u64,
    pub unpriced_requests: u64,
}

impl SpendingSummary {
    pub fn total(&self) -> ModelSpend {
        self.reported
            .combined(self.reserved)
            .combined(self.unsettled)
    }
}

impl SpendingHistory {
    pub fn record(&mut self, event: &Event) -> Result<()> {
        match &event.body {
            EventBody::ModelRequestStarted { id, reserved, .. } => {
                ensure!(
                    !self.reservations.contains_key(id),
                    "duplicate model request {id} in the journal"
                );
                self.reservations.insert(*id, (event.run_id, *reserved));
            }
            EventBody::ModelRequestFinished {
                id, usage, spent, ..
            } => {
                let &(run, reserved) = self
                    .reservations
                    .get(id)
                    .context("missing model request reservation")?;
                ensure!(
                    run == event.run_id,
                    "model request settlement crossed a run boundary"
                );
                ensure!(
                    match usage {
                        Some(usage) =>
                            spent.input_tokens == usage.input_tokens
                                && spent.output_tokens == usage.output_tokens,
                        None => *spent == reserved,
                    },
                    "invalid model request settlement"
                );
                self.reservations.remove(id);
                let bucket = if usage.is_some() {
                    &mut self.reported
                } else {
                    &mut self.reserved
                };
                *bucket = bucket.combined(*spent);
                self.completed += 1;
                self.unpriced += u64::from(spent.cost_usd.is_none());
            }
            _ => {}
        }
        Ok(())
    }

    pub fn spent(&self) -> ModelSpend {
        self.summary().total()
    }

    pub fn summary(&self) -> SpendingSummary {
        let mut unsettled = ModelSpend::default();
        let mut unpriced_requests = self.unpriced;
        for (_, reserve) in self.reservations.values() {
            unsettled = unsettled.combined(*reserve);
            unpriced_requests += u64::from(reserve.cost_usd.is_none());
        }
        let unsettled_requests = self.reservations.len() as u64;
        SpendingSummary {
            reported: self.reported,
            reserved: self.reserved,
            unsettled,
            requests: self.completed + unsettled_requests,
            unsettled_requests,
            unpriced_requests,
        }
    }
}
