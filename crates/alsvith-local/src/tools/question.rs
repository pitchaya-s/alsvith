use alsvith_core::{
    ToolSpec,
    question::{MAX_CHOICES, MAX_QUESTIONS, QUESTION_TOOL},
};
use serde_json::json;

pub(super) fn specification() -> ToolSpec {
    let id = json!({"type":"string","minLength":1,"maxLength":32,"pattern":"^[A-Za-z0-9_-]+$"});
    ToolSpec {
        name: QUESTION_TOOL.into(),
        description: "Ask the operator for decisions needed to continue. Use stable IDs and concise choices. Answers are returned as JSON. Never request passwords, keys, or secrets.".into(),
        needs_operator: true,
        schema: json!({
            "type":"object","required":["questions"],"additionalProperties":false,
            "properties": {"questions": {
                "type":"array","minItems":1,"maxItems":MAX_QUESTIONS,
                "items": {
                    "type":"object","required":["id","prompt","mode"],"additionalProperties":false,
                    "properties": {
                        "id":id, "prompt":{"type":"string","minLength":1,"maxLength":768},
                        "mode":{"type":"string","enum":["single","multiple","text"]},
                        "allow_text":{"type":"boolean","description":"Allow a custom text answer to a choice question"},
                        "choices":{"type":"array","maxItems":MAX_CHOICES,"description":"Provide choices for single and multiple modes",
                            "items":{"type":"object","required":["id","label"],"additionalProperties":false,
                                "properties":{"id":id,"label":{"type":"string","minLength":1,"maxLength":120},
                                              "detail":{"type":"string","maxLength":240}}}}
                    }
                }
            }}
        }),
    }
}
