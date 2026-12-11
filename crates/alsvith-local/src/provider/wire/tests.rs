use alsvith_core::{Message, Status, ToolResult, ToolSpec};

use super::*;

#[test]
fn provider_context_errors_have_typed_classification() {
    let cases = [
        (
            Protocol::Responses,
            json!({"code":"context_length_exceeded"}),
        ),
        (
            Protocol::Messages,
            json!({"type":"invalid_request_error","message":"prompt is too long: 42 tokens > 41 maximum"}),
        ),
        (
            Protocol::GenerateContent,
            json!({"status":"INVALID_ARGUMENT","message":"The input token count (42) exceeds the maximum number of tokens allowed (41)."}),
        ),
    ];
    for (protocol, error) in cases {
        assert!(context_overflow(protocol, &error));
        assert!(!context_overflow(
            protocol,
            &json!({"code":"rate_limit_exceeded","message":"Too many tokens per minute"}),
        ));
    }
}

#[test]
fn a_responses_overflow_is_recoverable_only_before_payload() {
    let rejection = json!({
        "type":"response.failed",
        "response":{"error":{"code":"context_length_exceeded"}}
    });
    let mut decoder = Decoder::new(ProviderKind::OpenaiResponses, false);
    assert!(
        decoder
            .push(&rejection, |_| {})
            .unwrap_err()
            .is::<ModelContextOverflow>()
    );
    for started in [
        json!({"type":"response.output_text.delta","delta":"Some text"}),
        json!({"type":"response.reasoning_summary_text.delta","delta":"A summary"}),
        json!({"type":"response.function_call_arguments.delta","delta":"{"}),
    ] {
        let mut decoder = Decoder::new(ProviderKind::OpenaiResponses, false);
        decoder.push(&started, |_| {}).unwrap();
        let error = decoder.push(&rejection, |_| {}).unwrap_err();
        assert!(!error.is::<ModelContextOverflow>());
        assert!(error.to_string().contains("after starting its response"));
    }
}

#[test]
fn a_reply_cut_off_at_the_output_limit_says_so_in_every_protocol() {
    for (kind, frame) in [
        (
            ProviderKind::OpenaiCompatible,
            json!({"choices":[{"delta":{},"finish_reason":"length"}]}),
        ),
        (
            ProviderKind::Anthropic,
            json!({"type":"message_delta","delta":{"stop_reason":"max_tokens"}}),
        ),
        (
            ProviderKind::Gemini,
            json!({"candidates":[{"content":{"parts":[]},"finishReason":"MAX_TOKENS"}]}),
        ),
    ] {
        let mut decoder = Decoder::new(kind, false);
        assert!(decoder.silent());
        decoder.push(&frame, |_| {}).unwrap();
        assert!(!decoder.silent(), "{kind:?}");
        let error = decoder.finish().err().unwrap().to_string();
        assert_eq!(
            error, "model used its output token budget before completing",
            "{kind:?}"
        );
    }
    let mut decoder = Decoder::new(ProviderKind::OpenaiCompatible, false);
    decoder
        .push(
            &json!({"choices":[{"delta":{},"finish_reason":"content_filter"}]}),
            |_| {},
        )
        .unwrap();
    assert_eq!(
        decoder.finish().err().unwrap().to_string(),
        "model stream ended without a supported complete response (stop reason: content_filter)"
    );
    // A frame without text, a call or a stop reason leaves the stream silent.
    let mut decoder = Decoder::new(ProviderKind::OpenaiCompatible, false);
    decoder
        .push(
            &json!({"choices":[{"delta":{"role":"assistant"},"finish_reason":null}]}),
            |_| {},
        )
        .unwrap();
    assert!(decoder.silent());
    decoder
        .push(
            &json!({"choices":[{"delta":{"content":"Hi"},"finish_reason":null}]}),
            |_| {},
        )
        .unwrap();
    assert!(!decoder.silent());
}

#[test]
fn exhausted_output_budget_does_not_trigger_context_recovery() {
    let mut decoder = Decoder::new(ProviderKind::OpenaiResponses, false);
    let error = decoder
        .push(
            &json!({
                "type":"response.incomplete",
                "response": { "incomplete_details": { "reason":"max_output_tokens" } }
            }),
            |_| {},
        )
        .unwrap_err();
    assert!(!error.is::<ModelContextOverflow>());
    assert!(error.to_string().contains("output token budget"));
}

#[test]
fn chatgpt_uses_the_hosted_tool_namespace_and_no_output_cap_field() -> Result<()> {
    let provider = ProviderConfig {
        reasoning_summary: crate::config::ReasoningSummary::Auto,
        ..ProviderConfig::new(ProviderKind::ChatgptOauth, "gpt-6-luna")
    };
    let tools = [ToolSpec {
        name: "files_read".into(),
        description: "fixture".into(),
        schema: json!({"type":"object"}),
        needs_operator: false,
    }];
    let history = [
        Message::user("read the fixture"),
        Message::Assistant {
            response: Completion {
                calls: vec![Call {
                    id: "fixture-call".into(),
                    name: "files_read".into(),
                    arguments: json!({"path":"fixture.md"}),
                    continuation: Some(json!({"namespace":"harness"})),
                }],
                ..Completion::default()
            },
        },
        Message::Tool {
            result: ToolResult {
                call_id: "fixture-call".into(),
                name: "files_read".into(),
                status: Status::Completed,
                content: "fixture text".into(),
                source: Some("fixture.md".into()),
                media: Vec::new(),
            },
        },
    ];
    let (route, body) = request(
        &provider,
        Inference {
            instructions: "synthetic",
            history: &history,
            tools: &tools,
            max_output_tokens: 512,
            effort: alsvith_core::ReasoningEffort::High,
            output_schema: None,
        },
    )?;
    assert_eq!(route, "responses");
    assert_eq!(body["stream"], true);
    assert_eq!(body["store"], false);
    assert_eq!(body["reasoning"]["effort"], "high");
    assert_eq!(body["reasoning"]["summary"], "auto");
    assert!(body.get("max_output_tokens").is_none());
    assert_eq!(body["tools"][0]["type"], "namespace");
    assert_eq!(body["tools"][0]["tools"][0]["name"], "files_read");
    assert_eq!(body["input"][1]["namespace"], "harness");
    assert_eq!(body["input"][2]["call_id"], "fixture-call");
    Ok(())
}

#[test]
fn gemini_thinking_controls_keep_summaries_separate_and_count_thought_tokens() -> Result<()> {
    let kind = ProviderKind::Gemini;
    let mut provider = ProviderConfig {
        reasoning_summary: crate::config::ReasoningSummary::Auto,
        reasoning_token_budget: Some(128),
        ..ProviderConfig::new(kind, "gemini-2.5-pro")
    };
    let inference = Inference {
        instructions: "",
        history: &[],
        tools: &[],
        max_output_tokens: 512,
        effort: Default::default(),
        output_schema: None,
    };
    crate::config::validate_provider(&provider)?;
    let (_, body) = request(&provider, inference)?;
    assert_eq!(
        body["generationConfig"]["thinkingConfig"],
        json!({"includeThoughts":true,"thinkingBudget":128})
    );

    provider.reasoning_efforts = Some(vec![alsvith_core::ReasoningEffort::High]);
    assert!(crate::config::validate_provider(&provider).is_err());
    provider.reasoning_token_budget = None;
    provider.model = "gemini-3-pro-preview".into();
    crate::config::validate_provider(&provider)?;
    let (_, body) = request(
        &provider,
        Inference {
            effort: alsvith_core::ReasoningEffort::High,
            ..inference
        },
    )?;
    assert_eq!(
        body["generationConfig"]["thinkingConfig"],
        json!({"includeThoughts":true,"thinkingLevel":"HIGH"})
    );

    let mut decoder = Decoder::new(kind, false);
    let mut updates = Vec::new();
    decoder.push(
        &json!({
            "candidates":[{
                "content":{"parts":[
                    {"thought":true, "text":"Summary"},
                    {"text":"Answer"},
                ]},
                "finishReason":"STOP",
            }],
            "usageMetadata":{"promptTokenCount":20,"candidatesTokenCount":12,"thoughtsTokenCount":7,"cachedContentTokenCount":8},
        }),
        |delta| match delta {
            ModelDelta::ReasoningSummary(text) => updates.push(("summary", text.to_owned())),
            ModelDelta::Text(text) => updates.push(("answer", text.to_owned())),
            ModelDelta::ToolCallProgress { .. } => unreachable!(),
        },
    )?;
    assert_eq!(
        updates,
        [("summary", "Summary".into()), ("answer", "Answer".into())],
    );
    let reply = decoder.finish()?;
    assert_eq!(reply.reasoning_summary, "Summary");
    assert_eq!(reply.completion.text, "Answer");
    let usage = reply.completion.usage.unwrap();
    assert_eq!(usage.output_tokens, 19);
    assert_eq!(usage.input_tokens, 20);
    assert_eq!(usage.cache_read_tokens, 8);
    Ok(())
}

#[test]
fn messages_usage_includes_cache_reads_and_writes_at_settlement() -> Result<()> {
    let mut decoder = Decoder::new(ProviderKind::Anthropic, false);
    for frame in [
        json!({"type":"message_start","message":{"usage":{
            "input_tokens":10,"cache_read_input_tokens":41,"cache_creation_input_tokens":36,
            "output_tokens":0,
        }}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":"Summary"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{
            "input_tokens":12,"output_tokens":18,
        }}),
        json!({"type":"message_stop"}),
    ] {
        decoder.push(&frame, |_| {})?;
    }
    let usage = decoder.finish()?.completion.usage.unwrap();
    assert_eq!(usage.input_tokens, 89);
    assert_eq!(usage.cache_read_tokens, 41);
    assert_eq!(usage.cache_write_tokens, 36);
    assert_eq!(usage.output_tokens, 18);
    Ok(())
}

#[test]
fn incremental_tool_calls_report_progress_and_finish_with_parsed_arguments() -> Result<()> {
    let arguments = r#"{"path":"notes.md"}"#;
    let (start, end) = arguments.split_at(8);
    let cases = [
        (
            ProviderKind::OpenaiCompatible,
            vec![
                json!({"choices":[{"delta":{"tool_calls":[{
                    "index":0, "id":"call", "function":{"name":"files_read","arguments":start},
                }]}}]}),
                json!({"choices":[{"delta":{"tool_calls":[{
                    "index":0, "function":{"arguments":end},
                }]}, "finish_reason":"tool_calls"}]}),
            ],
            vec![start.len(), arguments.len()],
        ),
        (
            ProviderKind::Anthropic,
            vec![
                json!({"type":"content_block_start","index":0,"content_block":{
                    "type":"tool_use","id":"call","name":"files_read","input":{},
                }}),
                json!({"type":"content_block_delta","index":0,"delta":{
                    "type":"input_json_delta","partial_json":start,
                }}),
                json!({"type":"content_block_delta","index":0,"delta":{
                    "type":"input_json_delta","partial_json":end,
                }}),
                json!({"type":"content_block_stop","index":0}),
                json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}}),
                json!({"type":"message_stop"}),
            ],
            vec![0, start.len(), arguments.len()],
        ),
    ];
    for (provider, frames, expected) in cases {
        let mut decoder = Decoder::new(provider, false);
        let mut received = Vec::new();
        for frame in frames {
            decoder.push(&frame, |update| {
                if let ModelDelta::ToolCallProgress {
                    index,
                    name,
                    argument_bytes,
                } = update
                {
                    assert_eq!((index, name), (0, "files_read"));
                    received.push(argument_bytes);
                }
            })?;
        }
        decoder.done();
        assert_eq!(received, expected);
        let calls = decoder.finish()?.completion.calls;
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call");
        assert_eq!(calls[0].arguments, json!({"path":"notes.md"}));
    }
    Ok(())
}

#[test]
fn sampling_settings_use_each_protocol_field_names_and_reject_unsupported_controls() -> Result<()> {
    let provider = |kind, sampling: Value| -> Result<ProviderConfig> {
        let compatible = kind == ProviderKind::OpenaiCompatible;
        Ok(ProviderConfig {
            base_url: compatible.then(|| "http://127.0.0.1:9/v1".into()),
            context_window: compatible.then_some(16_384),
            sampling: serde_json::from_value(sampling)?,
            ..ProviderConfig::new(kind, "fixture-model")
        })
    };
    let body = |kind, sampling: Value| -> Result<Value> {
        let provider = provider(kind, sampling)?;
        crate::config::validate_provider(&provider)?;
        let inference = Inference {
            instructions: "synthetic",
            history: &[],
            tools: &[],
            max_output_tokens: 512,
            effort: Default::default(),
            output_schema: None,
        };
        Ok(request(&provider, inference)?.1)
    };

    let chat = body(
        ProviderKind::OpenaiCompatible,
        json!({"temperature":0.2, "top_p":0.9, "top_k":40, "seed":7}),
    )?;
    assert_eq!(chat["temperature"], json!(0.2));
    assert_eq!(chat["top_p"], json!(0.9));
    assert_eq!(chat["top_k"], 40);
    assert_eq!(chat["seed"], 7);

    let responses = body(
        ProviderKind::OpenaiResponses,
        json!({"temperature":1, "top_p":0.5}),
    )?;
    assert_eq!(responses["temperature"], 1);
    assert_eq!(responses["top_p"], json!(0.5));

    let messages = body(ProviderKind::Anthropic, json!({"temperature":0, "top_k":5}))?;
    assert_eq!(messages["temperature"], 0);
    assert_eq!(messages["top_k"], 5);

    let gemini = body(
        ProviderKind::Gemini,
        json!({"temperature":1.5, "top_p":0.8, "top_k":32, "seed":-3}),
    )?;
    assert_eq!(
        gemini["generationConfig"],
        json!({"maxOutputTokens":512, "temperature":1.5, "topP":0.8, "topK":32, "seed":-3})
    );
    assert!(gemini.get("temperature").is_none());

    let unset = body(ProviderKind::OpenaiCompatible, json!({}))?;
    for field in ["temperature", "top_p", "top_k", "seed"] {
        assert!(
            unset.get(field).is_none(),
            "{field} was sent without a setting"
        );
    }

    for (kind, sampling, message) in [
        (
            ProviderKind::Anthropic,
            json!({"temperature":1.5}),
            "between 0 and 1",
        ),
        (
            ProviderKind::Gemini,
            json!({"temperature":-0.1}),
            "between 0 and 2",
        ),
        (
            ProviderKind::OpenaiCompatible,
            json!({"top_p":0}),
            "greater than 0",
        ),
        (
            ProviderKind::OpenaiCompatible,
            json!({"top_k":0}),
            "at least 1",
        ),
        (
            ProviderKind::OpenaiResponses,
            json!({"top_k":4}),
            "unavailable on Responses",
        ),
        (
            ProviderKind::Anthropic,
            json!({"seed":1}),
            "sampling.seed applies",
        ),
    ] {
        let error = crate::config::validate_provider(&provider(kind, sampling)?).unwrap_err();
        assert!(error.to_string().contains(message), "{error:#}");
    }
    let chatgpt = ProviderConfig {
        credential: Some("chatgpt:00000000-0000-4000-8000-000000000000".into()),
        ..provider(ProviderKind::ChatgptOauth, json!({"temperature":0.5}))?
    };
    let error = crate::config::validate_provider(&chatgpt).unwrap_err();
    assert!(
        error.to_string().contains("ChatGPT OAuth does not accept"),
        "{error:#}"
    );
    assert!(
        serde_json::from_value::<crate::config::Sampling>(json!({"max_tokens":1})).is_err(),
        "unknown sampling fields are rejected"
    );
    Ok(())
}

#[test]
fn anthropic_requests_mark_the_stable_prefix_and_the_newest_block_for_caching() -> Result<()> {
    use alsvith_core::{Call, Completion};

    let provider = |caching: Option<bool>, kind| ProviderConfig {
        prompt_caching: caching,
        ..ProviderConfig::new(kind, "fixture-model")
    };
    let tools = [ToolSpec {
        name: "files_read".into(),
        description: "Read a file".into(),
        needs_operator: false,
        schema: json!({"type":"object"}),
    }];
    let call = Call {
        id: "call_1".into(),
        name: "files_read".into(),
        arguments: json!({"path":"notes.md"}),
        continuation: None,
    };
    let history = [
        Message::user("Summarize my notes."),
        Message::Assistant {
            response: Completion {
                text: "Reading them.".into(),
                calls: vec![call],
                usage: None,
            },
        },
        Message::Tool {
            result: ToolResult {
                call_id: "call_1".into(),
                name: "files_read".into(),
                status: Status::Completed,
                content: "Buy oat milk.".into(),
                source: None,
                media: Vec::new(),
            },
        },
    ];
    let body = |config: &ProviderConfig, instructions: &str, history: &[Message]| {
        request(
            config,
            Inference {
                instructions,
                history,
                tools: &tools,
                max_output_tokens: 256,
                effort: Default::default(),
                output_schema: None,
            },
        )
        .map(|(_, body)| body)
    };
    let marker = json!({"type":"ephemeral"});
    let anthropic = provider(None, ProviderKind::Anthropic);

    let step = body(&anthropic, "Be brief.", &history)?;
    assert_eq!(
        step["system"],
        json!([{"type":"text", "text":"Be brief.", "cache_control":marker}])
    );
    assert!(step["tools"][0].get("cache_control").is_none());
    let newest = step["messages"][2]["content"]
        .as_array()
        .unwrap()
        .last()
        .unwrap();
    assert_eq!(newest["type"], "tool_result");
    assert_eq!(newest["cache_control"], marker);
    assert_eq!(
        step.to_string().matches("cache_control").count(),
        2,
        "earlier blocks stay unmarked, so a request never exceeds the breakpoint limit"
    );

    // The next request must repeat this one byte for byte up to the previous marker.
    let first = body(&anthropic, "Be brief.", &history[..1])?;
    assert_eq!(first["messages"][0]["content"][0]["cache_control"], marker);
    let mut replayed = step["messages"][0].clone();
    let mut original = first["messages"][0].clone();
    replayed["content"][0]
        .as_object_mut()
        .unwrap()
        .remove("cache_control");
    original["content"][0]
        .as_object_mut()
        .unwrap()
        .remove("cache_control");
    assert_eq!(replayed, original);

    let bare = body(&anthropic, "", &history[..1])?;
    assert_eq!(bare["system"], "");
    assert_eq!(bare["tools"][0]["cache_control"], marker);

    let disabled = body(
        &provider(Some(false), ProviderKind::Anthropic),
        "Be brief.",
        &history,
    )?;
    assert_eq!(disabled["system"], "Be brief.");
    assert!(!disabled.to_string().contains("cache_control"));

    let mut compatible = provider(None, ProviderKind::OpenaiCompatible);
    compatible.base_url = Some("http://127.0.0.1:9/v1".into());
    compatible.context_window = Some(16_384);
    assert!(
        !body(&compatible, "Be brief.", &history)?
            .to_string()
            .contains("cache_control")
    );
    compatible.prompt_caching = Some(true);
    let error = crate::config::validate_provider(&compatible).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("prompt_caching applies to Anthropic"),
        "{error}"
    );
    Ok(())
}

#[test]
fn pictures_use_each_protocol_content_shape_and_stay_out_when_the_model_lacks_them() -> Result<()> {
    use alsvith_core::{Media, ReasoningEffort};

    let image = Media {
        media_type: "image/png".into(),
        data: "iVBORw0KGgo=".into(),
    };
    let history = [Message::User {
        text: "What does the chart show?".into(),
        media: vec![image.clone()],
    }];
    let body = |kind, images: Option<bool>| {
        let provider = ProviderConfig {
            images,
            ..ProviderConfig::new(kind, "fixture-model")
        };
        request(
            &provider,
            Inference {
                instructions: "synthetic",
                history: &history,
                tools: &[],
                max_output_tokens: 256,
                effort: ReasoningEffort::default(),
                output_schema: None,
            },
        )
        .map(|(_, body)| body)
    };

    let chat = body(ProviderKind::OpenaiCompatible, None)?;
    assert_eq!(
        chat["messages"].as_array().unwrap().last().unwrap()["content"],
        json!([
            {"type":"text", "text":"What does the chart show?"},
            {"type":"image_url", "image_url":{"url":"data:image/png;base64,iVBORw0KGgo="}},
        ])
    );
    let responses = body(ProviderKind::OpenaiResponses, None)?;
    assert_eq!(
        responses["input"][0]["content"],
        json!([
            {"type":"input_text", "text":"What does the chart show?"},
            {"type":"input_image", "image_url":"data:image/png;base64,iVBORw0KGgo="},
        ])
    );
    let messages = body(ProviderKind::Anthropic, None)?;
    assert_eq!(
        messages["messages"][0]["content"][0],
        json!({"type":"image", "source":{
            "type":"base64", "media_type":"image/png", "data":"iVBORw0KGgo=",
        }})
    );
    assert_eq!(
        messages["messages"][0]["content"][1]["text"],
        "What does the chart show?"
    );
    let gemini = body(ProviderKind::Gemini, None)?;
    assert_eq!(
        gemini["contents"][0]["parts"],
        json!([
            {"inlineData":{"mimeType":"image/png", "data":"iVBORw0KGgo="}},
            {"text":"What does the chart show?"},
        ])
    );

    let declined = body(ProviderKind::OpenaiCompatible, Some(false))?;
    let declined = declined["messages"].as_array().unwrap().last().unwrap()["content"].clone();
    assert_eq!(
        declined,
        "What does the chart show?\n\n[1 picture was left out of this request because this model does not take pictures.]"
    );
    assert!(!declined.to_string().contains("iVBOR"));
    Ok(())
}

#[test]
fn tool_pictures_reach_each_protocol_after_the_whole_group_of_results() -> Result<()> {
    use alsvith_core::{Call, Completion, Media, ReasoningEffort};

    let image = Media {
        media_type: "image/png".into(),
        data: "iVBORw0KGgo=".into(),
    };
    let call = |id: &str| Call {
        id: id.into(),
        name: "files_read".into(),
        arguments: json!({"path": format!("{id}.png")}),
        continuation: None,
    };
    let result = |id: &str, media: Vec<Media>| Message::Tool {
        result: ToolResult {
            call_id: id.into(),
            name: "files_read".into(),
            status: Status::Completed,
            content: format!("Picture {id}.png"),
            source: Some(format!("{id}.png")),
            media,
        },
    };
    let history = [
        Message::user("Compare the screenshots."),
        Message::Assistant {
            response: Completion {
                calls: vec![call("before"), call("after")],
                ..Completion::default()
            },
        },
        result("before", vec![image.clone()]),
        result("after", vec![image.clone(), image.clone()]),
    ];
    let body = |kind, images: Option<bool>| {
        let provider = ProviderConfig {
            images,
            tool_mode: Some("compatible".into()),
            ..ProviderConfig::new(kind, "fixture-model")
        };
        request(
            &provider,
            Inference {
                instructions: "synthetic",
                history: &history,
                tools: &[],
                max_output_tokens: 256,
                effort: ReasoningEffort::default(),
                output_schema: None,
            },
        )
        .map(|(_, body)| body)
    };
    let url = json!({"type":"image_url", "image_url":{"url":"data:image/png;base64,iVBORw0KGgo="}});

    // Both tool messages answer the calls before the pictures arrive in a user message.
    let chat = body(ProviderKind::OpenaiCompatible, None)?;
    let messages = chat["messages"].as_array().unwrap();
    let roles: Vec<_> = messages
        .iter()
        .map(|message| message["role"].clone())
        .collect();
    assert_eq!(
        roles,
        ["system", "user", "assistant", "tool", "tool", "user"].map(|role| json!(role))
    );
    assert_eq!(
        messages[5]["content"],
        json!([
            {"type":"text", "text":"The files_read call before returned this picture:"},
            url,
            {"type":"text", "text":"The files_read call after returned these 2 pictures:"},
            url,
            url,
        ])
    );

    let responses = body(ProviderKind::OpenaiResponses, None)?;
    let output = &responses["input"][3]["output"];
    assert_eq!(output[0]["type"], "input_text");
    assert!(
        output[0]["text"]
            .as_str()
            .unwrap()
            .contains("Picture before.png")
    );
    assert_eq!(
        output[1],
        json!({"type":"input_image", "image_url":"data:image/png;base64,iVBORw0KGgo="})
    );

    let anthropic = body(ProviderKind::Anthropic, None)?;
    let results = &anthropic["messages"][2]["content"];
    assert_eq!(results[0]["type"], "tool_result");
    assert_eq!(results[0]["content"][0]["type"], "text");
    assert_eq!(
        results[1]["content"][2],
        json!({"type":"image", "source":{
            "type":"base64", "media_type":"image/png", "data":"iVBORw0KGgo=",
        }})
    );

    let gemini = body(ProviderKind::Gemini, None)?;
    let response = &gemini["contents"][2]["parts"][0]["functionResponse"];
    assert_eq!(response["response"]["output"], "Picture before.png");
    assert_eq!(
        response["parts"],
        json!([{"inlineData":{"mimeType":"image/png", "data":"iVBORw0KGgo="}}])
    );

    // A model without pictures reads a note in each result instead.
    let declined = body(ProviderKind::OpenaiCompatible, Some(false))?;
    let messages = declined["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 5);
    assert!(!declined.to_string().contains("iVBOR"));
    assert!(
        messages[4]["content"]
            .as_str()
            .unwrap()
            .contains("2 pictures were left out of this request")
    );
    Ok(())
}

#[test]
fn only_the_newest_tool_pictures_reach_a_request() {
    use alsvith_core::Media;

    let image = |data: &str| Media {
        media_type: "image/png".into(),
        data: data.into(),
    };
    let result = |id: &str, count: usize| Message::Tool {
        result: ToolResult {
            call_id: id.into(),
            name: "files_read".into(),
            status: Status::Completed,
            content: id.into(),
            source: None,
            media: (0..count).map(|n| image(&format!("{id}{n}AA="))).collect(),
        },
    };
    let fits = [result("a", 4), result("b", 4)];
    assert!(retire_tool_media(&fits).is_none());

    let history = [result("a", 4), result("b", 4), result("c", 2)];
    let retired = retire_tool_media(&history).unwrap();
    let Message::Tool { result: first } = &retired[0] else {
        panic!("expected a tool result");
    };
    assert_eq!(first.media, [image("a2AA="), image("a3AA=")]);
    assert_eq!(
        first.content,
        "a\n\n[2 pictures from this result are no longer sent to the model. Call the tool again to see them.]"
    );
    assert_eq!(json!(retired[1..]), json!(history[1..]));
    assert_eq!(retired.iter().map(|m| m.media().len()).sum::<usize>(), 8);
}

#[test]
fn gemini_reads_a_note_in_place_of_each_gif_picture() {
    use alsvith_core::{Call, Completion, Media, ReasoningEffort};

    let picture = |media_type: &str| Media {
        media_type: media_type.into(),
        data: "R0lGODlh".into(),
    };
    let history = [
        Message::User {
            text: "Compare these.".into(),
            media: vec![picture("image/gif"), picture("image/png")],
        },
        Message::Assistant {
            response: Completion {
                calls: vec![Call {
                    id: "read".into(),
                    name: "files_read".into(),
                    arguments: json!({"path": "spinner.gif"}),
                    continuation: None,
                }],
                ..Completion::default()
            },
        },
        Message::Tool {
            result: ToolResult {
                call_id: "read".into(),
                name: "files_read".into(),
                status: Status::Completed,
                content: "spinner.gif is a picture.".into(),
                source: None,
                media: vec![picture("image/gif")],
            },
        },
    ];
    let body = |kind| {
        request(
            &ProviderConfig::new(kind, "fixture-model"),
            Inference {
                instructions: "synthetic",
                history: &history,
                tools: &[],
                max_output_tokens: 256,
                effort: ReasoningEffort::default(),
                output_schema: None,
            },
        )
        .unwrap()
        .1
    };
    let gemini = body(ProviderKind::Gemini);
    let prompt = &gemini["contents"][0]["parts"];
    assert_eq!(prompt[0]["inlineData"]["mimeType"], "image/png");
    assert_eq!(
        prompt[1]["text"],
        "Compare these.\n\n[1 picture was left out of this request because this model does not take image/gif pictures.]"
    );
    assert_eq!(prompt.as_array().unwrap().len(), 2);
    let response = &gemini["contents"][2]["parts"][0]["functionResponse"];
    assert!(response.get("parts").is_none(), "{response}");
    assert!(
        response["response"]["output"]
            .as_str()
            .unwrap()
            .ends_with("because this model does not take image/gif pictures.]")
    );
    // Other protocols take GIF pictures as they are.
    let anthropic = body(ProviderKind::Anthropic);
    let blocks = anthropic["messages"][0]["content"].as_array().unwrap();
    assert!(
        blocks
            .iter()
            .any(|block| block["source"]["media_type"] == "image/gif")
    );
}

#[test]
fn documents_use_each_protocol_file_shape_and_stay_out_when_the_connection_declines_them()
-> Result<()> {
    use alsvith_core::{Call, Completion, DOCUMENT_MEDIA_TYPE, Media, ReasoningEffort};

    let pdf = Media {
        media_type: DOCUMENT_MEDIA_TYPE.into(),
        data: "JVBERi0xLjc=".into(),
    };
    let url = "data:application/pdf;base64,JVBERi0xLjc=";
    let history = [
        Message::User {
            text: "Summarize the report.".into(),
            media: vec![pdf.clone()],
        },
        Message::Assistant {
            response: Completion {
                calls: vec![Call {
                    id: "read".into(),
                    name: "files_read".into(),
                    arguments: json!({"path": "appendix.pdf"}),
                    continuation: None,
                }],
                ..Completion::default()
            },
        },
        Message::Tool {
            result: ToolResult {
                call_id: "read".into(),
                name: "files_read".into(),
                status: Status::Completed,
                content: "appendix.pdf is a PDF document.".into(),
                source: Some("appendix.pdf".into()),
                media: vec![pdf.clone()],
            },
        },
    ];
    let body = |kind, documents: Option<bool>| {
        let provider = ProviderConfig {
            documents,
            images: Some(false),
            tool_mode: Some("compatible".into()),
            ..ProviderConfig::new(kind, "fixture-model")
        };
        request(
            &provider,
            Inference {
                instructions: "synthetic",
                history: &history,
                tools: &[],
                max_output_tokens: 256,
                effort: ReasoningEffort::default(),
                output_schema: None,
            },
        )
        .map(|(_, body)| body)
    };

    // A connection without pictures still sends documents unless it declines them too.
    let chat = body(ProviderKind::OpenaiCompatible, None)?;
    let file = json!({"type":"file", "file":{"filename":"document-1.pdf", "file_data":url}});
    assert_eq!(
        chat["messages"][1]["content"],
        json!([{"type":"text", "text":"Summarize the report."}, file])
    );
    assert_eq!(
        chat["messages"][4]["content"],
        json!([
            {"type":"text", "text":"The files_read call read returned this document:"},
            file,
        ])
    );

    let responses = body(ProviderKind::OpenaiResponses, None)?;
    let file = json!({"type":"input_file", "filename":"document-1.pdf", "file_data":url});
    assert_eq!(responses["input"][0]["content"][1], file);
    assert_eq!(responses["input"][2]["output"][1], file);

    let anthropic = body(ProviderKind::Anthropic, None)?;
    let document = json!({"type":"document", "source":{
        "type":"base64", "media_type":"application/pdf", "data":"JVBERi0xLjc=",
    }});
    assert_eq!(anthropic["messages"][0]["content"][0], document);
    assert_eq!(
        anthropic["messages"][2]["content"][0]["content"][1],
        document
    );

    let gemini = body(ProviderKind::Gemini, None)?;
    let inline = json!({"inlineData":{"mimeType":"application/pdf", "data":"JVBERi0xLjc="}});
    assert_eq!(gemini["contents"][0]["parts"][0], inline);
    assert_eq!(
        gemini["contents"][2]["parts"][0]["functionResponse"]["parts"],
        json!([inline])
    );

    let declined = body(ProviderKind::OpenaiCompatible, Some(false))?;
    let messages = declined["messages"].as_array().unwrap();
    assert!(!declined.to_string().contains("JVBER"));
    assert_eq!(
        messages[1]["content"],
        "Summarize the report.\n\n[1 document was left out of this request because this model does not read PDF documents.]"
    );
    assert_eq!(messages.len(), 4);
    let output: Value = serde_json::from_str(messages[3]["content"].as_str().unwrap())?;
    assert!(
        output["output"]
            .as_str()
            .unwrap()
            .ends_with("because this model does not read PDF documents.]")
    );
    Ok(())
}

#[test]
fn body_fields_join_each_request_and_refuse_to_replace_its_reasoning_settings() -> Result<()> {
    use alsvith_core::ReasoningEffort;

    let history = [Message::user("Plan the release.")];
    let body = |kind, fields: Value, effort| {
        let provider = ProviderConfig {
            body: serde_json::from_value(fields).unwrap(),
            reasoning_efforts: Some(vec![ReasoningEffort::High]),
            ..ProviderConfig::new(kind, "fixture-model")
        };
        request(
            &provider,
            Inference {
                instructions: "synthetic",
                history: &history,
                tools: &[],
                max_output_tokens: 256,
                effort,
                output_schema: None,
            },
        )
        .map(|(_, body)| body)
    };

    let routed = body(
        ProviderKind::Openrouter,
        json!({"provider": {"sort": "price"}, "reasoning": {"exclude": true}}),
        ReasoningEffort::High,
    )?;
    assert_eq!(routed["provider"], json!({"sort": "price"}));
    assert_eq!(
        routed["reasoning"],
        json!({"effort": "high", "exclude": true})
    );
    assert_eq!(routed["messages"][1]["content"], "Plan the release.");

    // The same field passes while the turn leaves reasoning to the provider.
    let fields = json!({"reasoning_effort": "low"});
    let plain = body(
        ProviderKind::OpenaiCompatible,
        fields.clone(),
        ReasoningEffort::default(),
    )?;
    assert_eq!(plain["reasoning_effort"], "low");
    let error = body(
        ProviderKind::OpenaiCompatible,
        fields,
        ReasoningEffort::High,
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.starts_with("the connection's body field reasoning_effort would replace"),
        "{error}"
    );
    Ok(())
}
