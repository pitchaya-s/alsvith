use std::collections::BTreeMap;

use agent_client_protocol::schema::{
    CreateElicitationRequest, ElicitationAction, ElicitationContentValue, ElicitationFormMode,
    ElicitationPropertySchema, ElicitationSchema, ElicitationSessionScope, EnumOption,
    MultiSelectPropertySchema, SessionId, StringPropertySchema, ToolCallId,
};
use alsvith_core::question::{
    Answer, MAX_ANSWER_BYTES, Question, QuestionForm, QuestionMode, QuestionReply, QuestionRequest,
};

use crate::safe_text;

/// What a form of questions tells the user.
pub(crate) const MESSAGE: &str =
    "Answer the project questions to continue. Your replies are shared with the model.";

pub(super) fn request(session: SessionId, question: &QuestionRequest) -> CreateElicitationRequest {
    let scope = ElicitationSessionScope::new(session)
        .tool_call_id(ToolCallId::new(question.id.to_string()));
    CreateElicitationRequest::new(ElicitationFormMode::new(scope, schema(question)), MESSAGE)
}

/// The form for the questions, as the restricted JSON Schema that ACP and MCP forms share.
pub(crate) fn schema(question: &QuestionRequest) -> ElicitationSchema {
    let mut schema = ElicitationSchema::new();
    for question in &question.form.questions {
        let prompt = safe_text(&question.prompt);
        let field: ElicitationPropertySchema = match question.mode {
            QuestionMode::Single => StringPropertySchema::new()
                .title(prompt.clone())
                .one_of(choices(question))
                .into(),
            QuestionMode::Multiple => MultiSelectPropertySchema::titled(choices(question))
                .title(prompt.clone())
                .min_items(1_u64)
                .max_items(question.choices.len() as u64)
                .into(),
            QuestionMode::Text => text_field(prompt.clone()).into(),
        };
        let custom = custom_field(question);
        schema = schema.property(&question.id, field, custom.is_none());
        if let Some(field) = custom {
            schema = schema.property(
                field,
                text_field(prompt).description("Enter your own answer or select a choice above."),
                false,
            );
        }
    }
    schema
}

fn choices(question: &Question) -> Vec<EnumOption> {
    question
        .choices
        .iter()
        .map(|choice| {
            let title = if choice.detail.is_empty() {
                safe_text(&choice.label)
            } else {
                safe_text(&format!("{} · {}", choice.label, choice.detail))
            };
            EnumOption::new(&choice.id, title)
        })
        .collect()
}

fn text_field(title: String) -> StringPropertySchema {
    StringPropertySchema::new()
        .title(title)
        .min_length(1_u32)
        .max_length(MAX_ANSWER_BYTES as u32)
}

fn custom_field(question: &Question) -> Option<String> {
    (question.allow_text && question.mode != QuestionMode::Text)
        .then(|| format!("{}.custom", question.id))
}

pub(crate) fn reply(form: &QuestionForm, action: ElicitationAction) -> Option<QuestionReply> {
    let mut content = match action {
        ElicitationAction::Accept(accepted) => accepted.content?,
        ElicitationAction::Decline | ElicitationAction::Cancel => {
            return Some(QuestionReply::Skipped);
        }
        _ => return None,
    };
    let mut answers = BTreeMap::new();
    for question in &form.questions {
        answers.insert(question.id.clone(), answer(question, &mut content)?);
    }
    if !content.is_empty() {
        return None;
    }
    let reply = QuestionReply::Answered { answers };
    form.validate_reply(&reply).ok()?;
    Some(reply)
}

fn answer(
    question: &Question,
    content: &mut BTreeMap<String, ElicitationContentValue>,
) -> Option<Answer> {
    use ElicitationContentValue::{String as Text, StringArray};

    let selected = match (question.mode, content.remove(&question.id)) {
        (QuestionMode::Text, Some(Text(text))) => Some(Answer::Text(text)),
        (QuestionMode::Single, Some(Text(choice))) => {
            (!choice.is_empty()).then(|| Answer::Choices(vec![choice]))
        }
        (QuestionMode::Multiple, Some(StringArray(choices))) => {
            (!choices.is_empty()).then_some(Answer::Choices(choices))
        }
        (_, None) => None,
        _ => return None,
    };
    let custom = custom_field(question).and_then(|field| content.remove(&field));
    match (selected, custom) {
        (answer, None) => answer,
        (answer, Some(Text(custom))) if custom.trim().is_empty() => answer,
        (None, Some(Text(custom))) => Some(Answer::Text(custom)),
        _ => None,
    }
}

pub(super) fn preview(form: &QuestionForm) -> String {
    form.questions
        .iter()
        .map(|question| safe_text(&question.prompt))
        .collect::<Vec<_>>()
        .join("\n")
}
