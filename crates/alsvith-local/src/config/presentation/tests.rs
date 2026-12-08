use super::*;
use crate::config::{Settings, lua};

#[test]
fn shipped_declaration_is_the_effective_default() {
    let published: Settings = lua::read(DEFAULT_PRESENTATION_LUA, "bundled presentation").unwrap();
    published.ui.presentation.validate().unwrap();
    let defaults = Presentation::default();
    assert_eq!(
        lua::serialize(&published.ui.presentation).unwrap(),
        lua::serialize(&defaults).unwrap(),
    );
}

#[test]
fn overrides_retain_named_defaults_and_round_trip_tool_title() {
    let input = r#"return {
  slots = { "status", "composer", "transcript" },
  tool_title = "{{{tool.label}}}{?tool.has_source} @ {tool.source}{/}",
  status = {
    center = { "activity" },
  },
  labels = {
    streaming = "{title} is responding",
  },
  components = {
    activity = {
      text = "Active {status.center}",
      when = "streaming",
    },
  },
}"#;
    let presentation: Presentation = lua::read(input, "test presentation").unwrap();
    presentation.validate().unwrap();
    assert_eq!(presentation.status.left, ["status_left"]);
    assert_eq!(presentation.status.center, ["activity"]);
    assert!(presentation.components.contains_key("title"));
    assert_eq!(
        presentation.labels.streaming.source(),
        "{title} is responding"
    );
    assert_eq!(presentation.labels.composer.source(), "");
    assert_eq!(presentation.labels.composer_normal.source(), "Normal mode");
    let serialized = lua::serialize(&presentation).unwrap();
    let round_trip: Presentation = lua::read(&serialized, "test round trip").unwrap();
    round_trip.validate().unwrap();
    assert_eq!(
        round_trip.tool_title.source(),
        presentation.tool_title.source()
    );
    assert_eq!(round_trip.slots, presentation.slots);
    assert_eq!(
        round_trip.labels.streaming.source(),
        presentation.labels.streaming.source()
    );
    let rendered = round_trip.tool_title.render(
        |token| match token {
            Token::ToolLabel => "Read",
            Token::ToolSource => "{tool.label}",
            _ => "",
        },
        |condition| matches!(condition, Condition::ToolHasSource),
    );
    assert_eq!(rendered, "{Read} @ {tool.label}");
}

#[test]
fn rejects_unknown_and_misplaced_declarations() {
    for input in [
        r#"return {
  slots = { "review", "composer", "transcript" },
}"#,
        r#"return {
  tool_title = "{environment}",
}"#,
        r#"return {
  tool_title = "{?tool.has_source}{tool.source}",
}"#,
        r#"return {
  tool_title = "{?tool.has_source}{?tool.expanded}A{/}{/}",
}"#,
        r#"return {
  tool_title = "orphan {/}",
}"#,
        r#"return {
  tool_title = "{tool.label",
}"#,
        r#"return {
  components = {
    extra = {
      text = "A",
      when = "unknown",
    },
  },
}"#,
        r#"return {
  components = {
    extra = {
      text = "A",
      command = "approve",
    },
  },
}"#,
    ] {
        assert!(
            lua::read::<Presentation>(input, "invalid presentation").is_err(),
            "{input}"
        );
    }
    for input in [
        r#"return {
  slots = { "transcript" },
}"#,
        r#"return {
  slots = { "transcript", "composer", "composer" },
}"#,
        r#"return {
  header = { "missing" },
}"#,
        r#"return {
  tool_title = "{title}",
}"#,
        r#"return {
  tool_title = "{?streaming}{tool.label}{/}",
}"#,
        r#"return {
  tool_title = "  ",
}"#,
        r#"return {
  components = {
    extra = {
      text = "{tool.label}",
    },
  },
}"#,
        r#"return {
  components = {
    extra = {
      text = "A",
      when = "tool.expanded",
    },
  },
}"#,
        r#"return {
  labels = {
    composer = "{tool.label}",
  },
}"#,
    ] {
        let presentation: Presentation = lua::read(input, "test presentation").unwrap();
        assert!(presentation.validate().is_err(), "{input}");
    }
}
