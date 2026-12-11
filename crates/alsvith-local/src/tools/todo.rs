use std::fmt;

use alsvith_core::{
    Action, ActionContext, ActionResult, Effect, Plan, Status, ToolResult, ToolSpec,
};
use anyhow::{Result, ensure};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

pub(super) const TODO_TOOL: &str = "todo_update";

const MAX_ITEMS: usize = 50;
const MAX_TEXT_BYTES: usize = 200;

/// The model's working list for one request. Each call replaces the whole list, so the list
/// in force is the one in the conversation's latest completed call.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TodoList {
    pub items: Vec<TodoItem>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TodoItem {
    pub text: String,
    pub status: TodoStatus,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Done,
}

impl TodoStatus {
    const ALL: [Self; 3] = [Self::Pending, Self::InProgress, Self::Done];

    fn mark(self) -> &'static str {
        match self {
            Self::Pending => "[ ]",
            Self::InProgress => "[>]",
            Self::Done => "[x]",
        }
    }
}

impl TodoList {
    /// The list that a completed update set, or `None` for any other tool result.
    pub fn from_result(result: &ToolResult) -> Option<Self> {
        (result.name == TODO_TOOL && result.status == Status::Completed)
            .then(|| Self::parse(&result.content))
            .flatten()
    }

    /// Reads the list back from the text that `Display` wrote.
    fn parse(content: &str) -> Option<Self> {
        let items = content
            .lines()
            .map(|line| {
                let (mark, text) = line.split_at_checked(3)?;
                let status = TodoStatus::ALL
                    .into_iter()
                    .find(|status| status.mark() == mark)?;
                Some(TodoItem {
                    text: text.strip_prefix(' ')?.to_owned(),
                    status,
                })
            })
            .collect::<Option<_>>()?;
        Some(Self { items })
    }

    pub fn done(&self) -> usize {
        self.count(TodoStatus::Done)
    }

    fn count(&self, status: TodoStatus) -> usize {
        self.items
            .iter()
            .filter(|item| item.status == status)
            .count()
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            self.items.len() <= MAX_ITEMS,
            "the list holds at most {MAX_ITEMS} items"
        );
        for item in &self.items {
            ensure!(
                !item.text.trim().is_empty()
                    && item.text.len() <= MAX_TEXT_BYTES
                    && !item.text.chars().any(super::unsafe_display_character),
                "each item needs one line of text of up to {MAX_TEXT_BYTES} bytes"
            );
        }
        ensure!(
            self.count(TodoStatus::InProgress) <= 1,
            "mark at most one item in_progress"
        );
        Ok(())
    }

    fn progress(&self) -> String {
        if self.items.is_empty() {
            "cleared".into()
        } else {
            format!("{} of {} done", self.done(), self.items.len())
        }
    }
}

impl fmt::Display for TodoList {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, item) in self.items.iter().enumerate() {
            if index > 0 {
                formatter.write_str("\n")?;
            }
            write!(formatter, "{} {}", item.status.mark(), item.text.trim())?;
        }
        Ok(())
    }
}

pub(super) fn specification() -> ToolSpec {
    ToolSpec {
        name: TODO_TOOL.into(),
        description: "Show the user your steps for multi-step work. Each call replaces the list. Keep one item in_progress and mark each done when it is finished.".into(),
        needs_operator: false,
        schema: json!({
            "type":"object","required":["items"],"additionalProperties":false,
            "properties": {"items": {
                "type":"array","maxItems":MAX_ITEMS,
                "items": {
                    "type":"object","required":["text","status"],"additionalProperties":false,
                    "properties": {
                        "text":{"type":"string","maxLength":MAX_TEXT_BYTES},
                        "status":{"type":"string","enum":["pending","in_progress","done"]}
                    }
                }
            }}
        }),
    }
}

pub(super) fn prepare(arguments: Value) -> Result<Box<dyn Action>> {
    let list: TodoList = super::arguments(arguments)?;
    list.validate()?;
    Ok(Box::new(TodoAction {
        plan: Plan {
            effect: Effect::LocalCompute,
            target: "To-do list".into(),
            preview: list.to_string(),
        },
        list,
    }))
}

struct TodoAction {
    plan: Plan,
    list: TodoList,
}

#[async_trait]
impl Action for TodoAction {
    fn plan(&self) -> &Plan {
        &self.plan
    }

    async fn execute(self: Box<Self>, _: ActionContext) -> ActionResult {
        ActionResult::Completed {
            content: self.plan.preview,
            source: self.list.progress(),
            images: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(items: Value) -> Result<Box<dyn Action>> {
        prepare(json!({ "items": items }))
    }

    #[test]
    fn the_result_reads_back_as_the_same_list() -> Result<()> {
        let action = list(json!([
            {"text": "Read the parser", "status": "done"},
            {"text": " Add [x] a failing test ", "status": "in_progress"},
            {"text": "Fix the bug", "status": "pending"},
        ]))?;
        let content = action.plan().preview.clone();
        assert_eq!(
            content,
            "[x] Read the parser\n[>] Add [x] a failing test\n[ ] Fix the bug"
        );
        let parsed = TodoList::parse(&content).unwrap();
        assert_eq!(parsed.to_string(), content);
        assert_eq!(parsed.done(), 1);
        assert_eq!(parsed.progress(), "1 of 3 done");
        assert_eq!(parsed.items[1].status, TodoStatus::InProgress);
        assert_eq!(TodoList::parse("").unwrap().progress(), "cleared");

        let mut result = ToolResult {
            call_id: "call".into(),
            name: TODO_TOOL.into(),
            status: Status::Completed,
            content,
            source: None,
            images: Vec::new(),
        };
        assert_eq!(TodoList::from_result(&result), Some(parsed));
        result.status = Status::Failed;
        assert_eq!(TodoList::from_result(&result), None);
        result.status = Status::Completed;
        result.name = "files_read".into();
        assert_eq!(TodoList::from_result(&result), None);
        for other in ["Read the parser", "[x]", "[?] One", "[x] One\n\n[ ] Two"] {
            assert!(TodoList::parse(other).is_none(), "{other:?}");
        }
        Ok(())
    }

    #[test]
    fn a_list_needs_single_line_items_and_one_step_in_progress() {
        assert!(list(json!([])).is_ok());
        for (items, expected) in [
            (
                json!([{"text": "One", "status": "in_progress"}, {"text": "Two", "status": "in_progress"}]),
                "at most one item",
            ),
            (
                json!([{"text": "  ", "status": "pending"}]),
                "one line of text",
            ),
            (
                json!([{"text": "One\n[x] Two", "status": "pending"}]),
                "one line of text",
            ),
            (
                json!([{"text": "x".repeat(MAX_TEXT_BYTES + 1), "status": "pending"}]),
                "one line of text",
            ),
            (
                json!(vec![
                    json!({"text": "One", "status": "pending"});
                    MAX_ITEMS + 1
                ]),
                "at most 50 items",
            ),
            (
                json!([{"text": "One", "status": "started"}]),
                "registered schema",
            ),
            (
                json!([{"text": "One", "status": "done", "note": "extra"}]),
                "registered schema",
            ),
        ] {
            let error = list(items).err().unwrap();
            assert!(error.to_string().contains(expected), "{error}");
        }
    }
}
