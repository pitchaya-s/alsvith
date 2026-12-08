use std::{collections::BTreeSet, time::Duration};

use anyhow::{Context, Result, ensure};
use futures_util::StreamExt;
use reqwest::{RequestBuilder, header};
use serde_json::Value;

use crate::{accounts::inference::ModelEntry, config::ProviderKind};

pub(super) async fn fetch(request: RequestBuilder, kind: ProviderKind) -> Result<Vec<ModelEntry>> {
    let response = request
        .header(header::ACCEPT, "application/json")
        .timeout(Duration::from_secs(8))
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("could not contact the model catalog"))?;
    ensure!(
        response.status().is_success(),
        "model catalog returned HTTP {}",
        response.status()
    );
    let mut stream = response.bytes_stream();
    let mut data = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| anyhow::anyhow!("model catalog disconnected"))?;
        ensure!(
            data.len() + chunk.len() <= 2 * 1024 * 1024,
            "model catalog exceeds its size limit"
        );
        data.extend_from_slice(&chunk);
    }
    let payload: Value = serde_json::from_slice(&data)
        .map_err(|_| anyhow::anyhow!("model catalog returned malformed JSON"))?;
    let gemini = kind == ProviderKind::Gemini;
    let models = payload[if gemini { "models" } else { "data" }]
        .as_array()
        .context("model catalog has no model list")?;
    let mut seen = BTreeSet::new();
    Ok(models
        .iter()
        .filter_map(|model| {
            let id = if gemini {
                let methods = model["supportedGenerationMethods"].as_array()?;
                methods
                    .iter()
                    .any(|method| method == "generateContent")
                    .then_some(())?;
                model["name"].as_str()?.strip_prefix("models/")?
            } else {
                model["id"].as_str()?
            };
            if id.is_empty()
                || id.len() > 200
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"/-_:.@".contains(&b))
                || !seen.insert(id)
            {
                return None;
            }
            let label = model["display_name"]
                .as_str()
                .or_else(|| model["displayName"].as_str())
                .or_else(|| model["name"].as_str())
                .filter(|text| !text.is_empty() && text.len() <= 240)
                .unwrap_or(id)
                .to_owned();
            let window = ["inputTokenLimit", "context_length"]
                .into_iter()
                .find_map(|field| model[field].as_u64())
                .and_then(|value| usize::try_from(value).ok())
                .filter(|window| (1024..=2_000_000).contains(window));
            Some((id.to_owned(), label, window))
        })
        .take(2000)
        .collect())
}
