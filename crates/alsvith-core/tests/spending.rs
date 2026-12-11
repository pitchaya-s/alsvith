use alsvith_core::{
    Event, EventBody, ModelPurpose, ModelSpend, SpendingHistory, TokenPrices, Usage, Usd,
};
use anyhow::Result;
use uuid::Uuid;

#[test]
fn prices_use_fixed_point_cache_rates_and_round_each_request_up() -> Result<()> {
    let prices: TokenPrices =
        serde_json::from_str(r#"{"input":0.03,"output":1,"cache_read":0.01,"cache_write":0.05}"#)?;
    let usage = Usage {
        input_tokens: 400,
        output_tokens: 81,
        cache_read_tokens: 200,
        cache_write_tokens: 101,
    };
    assert_eq!(prices.cost(&usage).micros(), 92);
    for micros in [0, 1, 123_456, 4_999_999, 999_999_999_999_999] {
        let exact = Usd::from_micros(micros);
        assert_eq!(
            serde_json::from_str::<Usd>(&serde_json::to_string(&exact)?)?,
            exact
        );
    }
    for invalid in ["-1", "0.0000001", "1000000001"] {
        assert!(serde_json::from_str::<Usd>(invalid).is_err());
    }
    Ok(())
}

#[test]
fn a_settlement_needs_the_original_reservation_and_recovery_counts_unsettled_requests() -> Result<()>
{
    let session_id = Uuid::new_v4();
    let run_id = Uuid::new_v4();
    let id = Uuid::new_v4();
    let (reservation, measured) = (
        ModelSpend {
            input_tokens: 300,
            output_tokens: 128,
            cost_usd: Some(Usd::from_micros(500)),
        },
        ModelSpend {
            input_tokens: 90,
            output_tokens: 32,
            cost_usd: Some(Usd::from_micros(100)),
        },
    );
    let event = |run, body| Event {
        session_id,
        run_id: run,
        sequence: None,
        body,
    };
    let reserve = |id| EventBody::ModelRequestStarted {
        id,
        purpose: ModelPurpose::Inference,
        reserved: reservation,
    };
    let settlement = |id| EventBody::ModelRequestFinished {
        id,
        spent: measured,
        usage: Some(Usage {
            input_tokens: measured.input_tokens,
            output_tokens: measured.output_tokens,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
        }),
        elapsed_ms: 1,
        first_delta_ms: None,
        fallback: None,
    };
    let mut history = SpendingHistory::default();
    history.record(&event(run_id, reserve(id)))?;
    assert_eq!(history.spent(), reservation);
    assert!(
        history
            .record(&event(Uuid::new_v4(), settlement(id)))
            .is_err()
    );
    assert_eq!(history.spent(), reservation);
    history.record(&event(run_id, settlement(id)))?;
    let second_stage = Uuid::new_v4();
    history.record(&event(second_stage, reserve(Uuid::new_v4())))?;
    let summary = history.summary();
    assert_eq!(summary.requests, 2);
    assert_eq!(summary.unsettled_requests, 1);
    assert_eq!(summary.reported, measured);
    assert_eq!(summary.unsettled, reservation);
    assert_eq!(summary.total().cost_usd.unwrap().micros(), 600);
    Ok(())
}
