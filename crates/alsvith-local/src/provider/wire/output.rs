use serde_json::{Value, json};

use super::Protocol;

pub(super) fn apply(protocol: Protocol, body: &mut Value, schema: &Value) {
    let strict = json!({
        "name": "alsvith_output",
        "strict": true,
        "schema": schema,
    });
    match protocol {
        Protocol::Responses => {
            body["text"]["format"] = strict;
            body["text"]["format"]["type"] = json!("json_schema");
        }
        Protocol::ChatCompletions => {
            body["response_format"] = json!({
                "type": "json_schema",
                "json_schema": strict,
            });
        }
        Protocol::Messages => {
            body["output_config"]["format"] = json!({
                "type": "json_schema",
                "schema": schema,
            });
        }
        Protocol::GenerateContent => {
            body["generationConfig"]["responseMimeType"] = json!("application/json");
            body["generationConfig"]["responseJsonSchema"] = schema.clone();
        }
    }
}
