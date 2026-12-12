use alsvith_core::ModelSpend;

use super::Session;

pub(super) struct ModelRequestUsage {
    pub spend: ModelSpend,
    pub reported: bool,
    pub elapsed_ms: u64,
    pub first_delta_ms: Option<u64>,
}

impl ModelRequestUsage {
    pub(super) fn describe(&self) -> String {
        let basis = if self.reported {
            "Provider usage"
        } else {
            "Reserved usage"
        };
        let mut detail = format!(
            "\n{basis} · {} input · {} output tokens\n{} ms model request",
            self.spend.input_tokens, self.spend.output_tokens, self.elapsed_ms,
        );
        if let Some(first) = self.first_delta_ms {
            detail.push_str(&format!(" · {first} ms to first output"));
        }
        if let Some(cost) = self.spend.cost_usd {
            detail.push_str(&format!("\nEstimated charge ${cost}"));
        }
        detail
    }
}

impl Session {
    pub(crate) fn usage_summary(&self) -> Option<String> {
        let output =
            (self.output_total > 0).then(|| format!("{} output tokens", self.output_total));
        let cost = self
            .latest_model_request
            .as_ref()
            .and_then(|request| request.spend.cost_usd)
            .map(|cost| format!("≈${cost} last request"));
        match (output, cost) {
            (Some(output), Some(cost)) => Some(format!("{output} · {cost}")),
            (output, cost) => output.or(cost),
        }
    }

    pub(crate) fn request_metrics(&self) -> (String, String, String) {
        let Some(request) = &self.latest_model_request else {
            return Default::default();
        };
        let spend = &request.spend;
        let basis = if request.reported { "" } else { "Reserved " };
        (
            format!(
                "{basis}{} in / {} out",
                spend.input_tokens, spend.output_tokens
            ),
            spend
                .cost_usd
                .map(|value| format!("~${value}"))
                .unwrap_or_default(),
            format!("{} ms", request.elapsed_ms),
        )
    }
}
