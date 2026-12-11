use std::time::Duration;

use anyhow::{Result, anyhow, ensure};
use tokio::time::{Instant, timeout};
use uuid::Uuid;

use crate::{
    Event, EventBody, EventSink, Fallback, Inference, Journal, Model, ModelPurpose, ModelReply,
    ModelSink, ModelSpend, TokenPrices, Usage,
};

use super::{Budget, Run, RunOutcome, commit_event, limits::ExecutionLimits};

/// Carries a request's deadline and model spending through its workflow stages.
pub struct RunAllowance {
    session_id: Uuid,
    pub(super) deadline: Instant,
    pub(super) meter: Meter,
    pub(super) operator_input: bool,
}

impl Run<'_> {
    pub fn allowance(&self, deadline: Instant, spent: ModelSpend) -> Result<RunAllowance> {
        Ok(RunAllowance {
            session_id: self.session_id,
            deadline,
            meter: Meter::new(self.budget, self.model.prices(), spent)?,
            operator_input: self.reviewer.accepts_questions(),
        })
    }

    pub(super) fn model_dispatch(&self, run_id: Uuid, deadline: Instant) -> ModelDispatch<'_> {
        ModelDispatch {
            session_id: self.session_id,
            run_id,
            model: self.model,
            journal: self.journal,
            emit: &self.emit,
            limits: self.limits(),
            deadline,
        }
    }
}

impl RunAllowance {
    pub fn restore_operator_input(&mut self, checkpoint: &crate::RecoveryCheckpoint) {
        self.operator_input = checkpoint.operator_input();
    }

    pub(super) fn validate_for(&self, run: &Run<'_>) -> Result<()> {
        ensure!(
            self.session_id == run.session_id
                && self.meter.budget == run.budget
                && self.meter.prices == run.model.prices(),
            "the execution allowance belongs to a different session or model budget"
        );
        Ok(())
    }
}

pub(super) struct Meter {
    budget: Budget,
    prices: Option<TokenPrices>,
    spent: ModelSpend,
}

impl Meter {
    pub(super) fn new(
        budget: Budget,
        prices: Option<TokenPrices>,
        spent: ModelSpend,
    ) -> Result<Self> {
        ensure!(
            budget.cost_usd.is_none() || prices.is_some(),
            "cost budget requires pricing for the selected model"
        );
        ensure!(
            budget.cost_usd.is_none() || spent.total_tokens() == 0 || spent.cost_usd.is_some(),
            "recovery lacks cost accounting for a previous request"
        );
        Ok(Self {
            budget,
            prices,
            spent,
        })
    }

    fn reserve(&self, input: usize, output: u32) -> Result<ModelSpend, String> {
        let input_tokens = input as u64;
        let output_tokens = u64::from(output);
        let reserve = ModelSpend {
            input_tokens,
            output_tokens,
            cost_usd: self
                .prices
                .map(|prices| prices.estimate(input_tokens, output_tokens)),
        };
        match self.exceeded(self.spent.combined(reserve)) {
            Some(kind) => Err(format!(
                "next model request would exceed the turn's {kind} budget"
            )),
            None => Ok(reserve),
        }
    }

    /// Charge a finished request. A fallback's reply is charged at the prices of the model
    /// that answered.
    fn settle(
        &mut self,
        reserved: ModelSpend,
        usage: Option<&Usage>,
        fallback: Option<&Fallback>,
    ) -> ModelSpend {
        let prices = fallback.map_or(self.prices, |fallback| fallback.prices);
        let spent = usage.map_or(reserved, |usage| ModelSpend {
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cost_usd: prices.map(|prices| prices.cost(usage)),
        });
        self.spent = self.spent.combined(spent);
        spent
    }

    fn exceeded(&self, spent: ModelSpend) -> Option<&'static str> {
        if self
            .budget
            .total_tokens
            .is_some_and(|limit| spent.total_tokens() > limit)
        {
            Some("total token")
        } else if self
            .budget
            .cost_usd
            .zip(spent.cost_usd)
            .is_some_and(|(limit, cost)| cost > limit)
        {
            Some("estimated cost")
        } else {
            None
        }
    }
}

pub(super) struct ModelDispatch<'a> {
    pub session_id: Uuid,
    pub run_id: Uuid,
    pub model: &'a dyn Model,
    pub journal: &'a dyn Journal,
    pub emit: &'a EventSink,
    pub limits: ExecutionLimits<'a>,
    pub deadline: Instant,
}

pub(super) struct ModelRequest<'a> {
    pub input_bytes: usize,
    pub purpose: ModelPurpose,
    pub inference: Inference<'a>,
    pub sink: ModelSink<'a>,
    pub timeout: Option<Duration>,
}

pub(super) enum DispatchFailure {
    Budget(String),
    Model(anyhow::Error),
    Stopped(RunOutcome),
}

impl ModelDispatch<'_> {
    pub(super) async fn generate(
        &self,
        meter: &mut Meter,
        request: ModelRequest<'_>,
    ) -> Result<Result<ModelReply, DispatchFailure>> {
        let ModelRequest {
            input_bytes,
            purpose,
            inference,
            mut sink,
            timeout: limit,
        } = request;
        if let Err(stop) = self.limits.validate_scope(self.deadline).await {
            return Ok(Err(DispatchFailure::Stopped(stop)));
        }
        let reserved = match meter.reserve(input_bytes, inference.max_output_tokens) {
            Ok(reserved) => reserved,
            Err(detail) => return Ok(Err(DispatchFailure::Budget(detail))),
        };
        let id = Uuid::new_v4();
        self.commit(EventBody::ModelRequestStarted {
            id,
            purpose,
            reserved,
        })
        .await?;
        let started = Instant::now();
        let mut first_delta_ms = None;
        let cancel = self.limits.cancel.child_token();
        let guard = cancel.clone().drop_guard();
        let first_delta = &mut first_delta_ms;
        let generate = self.model.generate(
            inference,
            Box::new(move |delta| {
                first_delta.get_or_insert_with(|| millis(started.elapsed()));
                sink(delta);
            }),
            cancel,
        );
        let outcome = self
            .limits
            .while_running(self.deadline, async {
                if let Some(limit) = limit {
                    timeout(limit, generate)
                        .await
                        .unwrap_or_else(|_| Err(anyhow!("compaction exceeded its time limit")))
                } else {
                    generate.await
                }
            })
            .await;
        drop(guard);
        let (usage, fallback) = match &outcome {
            Ok(Ok(reply)) => (reply.completion.usage.clone(), reply.fallback.clone()),
            _ => (None, None),
        };
        let spent = meter.settle(reserved, usage.as_ref(), fallback.as_ref());
        self.commit(EventBody::ModelRequestFinished {
            id,
            spent,
            usage,
            elapsed_ms: millis(started.elapsed()),
            first_delta_ms,
            fallback: fallback.map(Box::new),
        })
        .await?;
        Ok(match outcome {
            Err(stop) => Err(DispatchFailure::Stopped(stop)),
            Ok(Err(error)) => Err(DispatchFailure::Model(error)),
            Ok(Ok(reply)) => match meter.exceeded(meter.spent) {
                Some(kind) => Err(DispatchFailure::Stopped(RunOutcome::Failed(format!(
                    "provider usage exceeded the turn's {kind} budget"
                )))),
                None => Ok(reply),
            },
        })
    }

    async fn commit(&self, body: EventBody) -> Result<()> {
        commit_event(
            self.journal,
            self.emit,
            Event {
                session_id: self.session_id,
                run_id: self.run_id,
                sequence: None,
                body,
            },
        )
        .await
    }
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}
