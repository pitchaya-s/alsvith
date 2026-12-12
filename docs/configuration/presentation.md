# Presentation and Markdown

The settings here live under `ui.presentation`. Use `/reload` to apply valid presentation changes to the current transcript. [Customize the terminal](terminal.md)

## Density and disclosure

Set `density` to `"standard"` for normal spacing, `"compact"` to remove gaps between messages and composer padding, or `"spacious"` for extra room where it fits. Set `tool_preview` to 0–12 to show the first few lines of collapsed tool results. The default is 0. Long lines are clipped to the available width. Expand an entry to read its wrapped contents. The terminal marks text shortened at the 64 KiB entry limit.

Set `edit_preview` to 0–12 rows to control the inline diff shown for completed file writes. The default is 6. Expand a write entry to inspect its full diff and tool report. Copy the entry to get the original unified patch.

`collapsed_marker` and `expanded_marker` control the tool and reasoning indicators. Each accepts up to eight characters on one line. For example, use `collapsed_marker = "▶"` and `expanded_marker = "▼"`. The defaults are `[+]` and `[-]`.

## Style Markdown

Each Markdown section has separate style and size settings. Set colors with terminal color names, RGB values such as `#90C2FF`, or theme names such as `accent`. The terminal controls glyph sizes. Alsvith sizes blocks in columns and rows.

```lua
return {
  ui = {
    presentation = {
      markdown = {
        headings = {
          style = { foreground = "accent", bold = true },
          levels = { h2 = { style = { bold = false, underline = true } } },
        },
        code_blocks = { size = { columns = 80, indent = 2 }, line_numbers = true },
        tables = { header_style = { bold = true }, column_padding = 1 },
        lists = { bullets = { "•", "◦" }, nest_indent = 2 },
        horizontal_rules = { character = "─", size = { columns = 36 } },
      },
      user_message = {
        rail = { text = "▎ " },
      },
    },
  },
}
```

Tune paragraphs, headings, code, lists, tables, quotes, rules, links, and inline styles in `ui.presentation.markdown`. Use `enabled = false` to display raw Markdown, or `render_markdown_fences = false` to show Markdown examples as source. Control formatting of user messages in `ui.presentation.user_message`. Use `tables.border = "minimal"` for open ASCII dividers, `lists.bullets = { "" }` to hide bullets, and `horizontal_rules.character = ""` to hide rules. Use `/reload` to apply new styles to the open transcript. [Every shipped setting](defaults.md)

## Panels, labels, and tool details

| Field | Value and effect |
| --- | --- |
| `slots` | Order of `"header"`, `"transcript"`, `"composer"`, `"status"`, and `"hints"` in layouts that use slots. Include the transcript and composer. |
| `inspector` | Up to eight component names for the side panel in `adaptive` and `split`. Use `alsvith.array({})` to hide the resting panel. Active tasks follow the components when space permits. |
| `header` | List of named components at the top of the terminal. |
| `status.left`, `status.center`, `status.right` | Lists of named presentation components wrapping the status groups. Use `ui.status` to choose the underlying status modules. |
| `components.NAME.text` | Template to render for the component. |
| `components.NAME.when` | Optional condition for displaying it. |
| `components.NAME.style` | `"muted"` by default or `"heading"` text style. |
| `components.NAME.min_height` | Minimum number of rows for the component, default 0. |
| `tool_title` | Default tool title template. |
| `renderers.NAME.label`, `renderers.NAME.title` | Optional tool display label and title template for an exact tool name. |
| `renderers.NAME.output` | Format expanded results as `"plain"` (default), `"markdown"`, or `"diff"`. Markdown uses the conversation's formatting settings. Diff uses the same colors as the review preview. |
| `labels.empty_transcript` | Template for an empty conversation. |
| `labels.composer_placeholder` | Template inside an empty composer. |
| `labels.composer`, `labels.composer_normal` | Templates above the composer in insert and normal mode. |
| `labels.streaming` | Template shown during streaming. |
| `labels.window_title` | Template for the terminal window's title. The shipped title names the conversation and says when an approval or a question is waiting. Set it to `""` to leave the title alone. |
| `labels.user`, `labels.assistant` | Plain author labels, empty by default. |

For a custom tool that produces Markdown, set `ui.presentation.renderers.report.output = "markdown"` in Lua. To expand it by default, set `ui.tools.report = "expanded"`. The format applies to saved and live results after reload.

Insert a template value with `{name}`, or show a fragment conditionally with `{?condition}text{/}`. Double braces display literal braces.

| Template area | Tokens | Conditions |
| --- | --- | --- |
| Panels and interface labels | `title`, `metadata`, `mode`, `attachment_count`, `status.left`, `status.center`, `status.right` | `has_metadata`, `has_attachments`, `has_status_left`, `has_status_center`, `has_status_right`, `editor_focused`, `transcript_focused`, `streaming`, `review_pending`, `question_pending` |
| Session and request data in panels and labels | `workspace`, `agent`, `model`, `policy`, `display`, `context`, `tokens`, `latency`, `cost` | `has_display`, `has_context`, `has_request`, `has_cost` |
| Tool titles | `tool.label`, `tool.name`, `tool.source`, `tool.status` | `tool.has_source`, `tool.expanded` |

For example, this inspector shows the model receiving the next prompt, then the duration and estimated charge of the last request. The same component names work in a custom grid.

```lua
return {
  ui = {
    layout = "split",
    presentation = {
      inspector = { "recipient", "request_time" },
      components = {
        recipient = { text = "{agent} / {model}", style = "heading" },
        request_time = {
          when = "has_request",
          text = "{latency}{?has_cost}   {cost}{/}",
        },
      },
    },
  },
}
```

## Shared style and size fields

A `style` table can set `foreground` and `background` colors and Boolean `bold`, `italic`, `underline`, `dim`, `strikethrough`, and `reverse` modifiers. Set a modifier to `false` to clear an inherited value. Colors accept standard terminal color names, `#RRGGBB`, `"default"`, and the theme colors `"accent"`, `"muted"`, `"warning"`, `"success"`, `"danger"`, `"surface"`, `"surface_text"`, `"panel"`, `"panel_text"`, `"selection"`, and `"selection_text"`.

| Key under `size` | Meaning |
| --- | --- |
| `columns` | Maximum width, 1–512 terminal columns. |
| `indent` | Left padding, up to 32 columns. |
| `before`, `after` | Empty rows above and below, up to eight each. |
| `line_spacing` | Empty rows between wrapped lines, up to four. |

The terminal controls font size. Use size settings to adjust the block's width and spacing.

## Start screen

A new conversation in the conversation or split layout has a centered heading, composer, session status, and command shortcuts. The start screen fits terminals with at least 32 columns and 18 rows. Resumed and forked sessions open in the regular conversation layout. The compact and custom grid layouts place their own panels.

| Key under `ui.presentation.welcome` | Value and effect |
| --- | --- |
| `enabled` | Boolean, `true` by default. Set `false` to use the conversation layout from the first prompt. |
| `width` | Maximum width of the start screen content, 32–240 columns. Default 76. |
| `inspector` | Up to eight component names for the side panel in `split`. Use `alsvith.array({})` to hide the resting panel. Active tasks follow the components when space permits. |
| `header` | Components to show in the header slot. Defaults to `welcome_title` and `metadata` for workspace access. |
| `commands` | Up to eight slash command names or aliases, without the leading `/`, in display order. Defaults to sessions, workspace, tasks, and display. Available shortcuts wrap within the hints slot. Use `alsvith.array({})` to clear the list. |
| `descriptions` | Short captions keyed by command name. If all captions fit and the screen has at least 22 rows, shortcuts appear in two columns. An empty caption or compact density selects the short list. |
| `command_style` | Style for the shortcuts. The shipped style uses bold accent text. |

Click a shortcut with mouse input enabled, or type its slash command. The shortcuts respect your enabled commands and keep each action's configured arguments. A command that takes an argument opens in the composer when the draft is empty. While slash suggestions are open, the hints show how to navigate them.

After the first turn starts, the conversation expands and the composer moves below the transcript. `ui.presentation.edge_padding` sets the margin on each side in the built-in layouts, from 0 to 8 columns with a default of 2. The margin shrinks on narrow terminals. Set `ui.reading_width` for a narrower column. [Terminal options](terminal.md#terminal-options)

## Composer

| Key under `ui.presentation.composer` | Value and effect |
| --- | --- |
| `focus_rail` | Boolean, `false` by default. Set to `true` to style the left edge of the composer while it has focus. |
| `rail_style` | Style table for the focused edge. The shipped style uses the accent color as the background and the composer surface color for the prompt glyph. |

Use `themes.NAME.composer_background` and `composer_foreground` for the editor surface and `labels.composer_placeholder` for the empty prompt.

## Markdown

Set `markdown.enabled` to control rendering, and `markdown.render_markdown_fences` to control rendering inside fences labeled `markdown` or `md`. Both default to true. The same settings apply to live and saved replies.

| Key under `markdown` | Options |
| --- | --- |
| `body` | Base style for text. |
| `paragraphs.style`, `paragraphs.size` | Paragraph formatting. |
| `headings.style`, `headings.size`, `headings.levels` | Shared heading style and size, and per-level `h1` through `h6` overrides with their own style and size. |
| `code_blocks.style`, `code_blocks.size` | Block style and dimensions. |
| `code_blocks.show_language`, `code_blocks.language_style` | Show and style the fence language label. Enabled by default. |
| `code_blocks.highlight_keywords`, `code_blocks.keyword_style` | Enable and style keyword highlighting. Enabled by default. |
| `code_blocks.line_numbers`, `code_blocks.line_number_style` | Show and style the line-number column. Hidden by default. |
| `tables.style`, `tables.size`, `tables.header_style`, `tables.border_style` | Table, heading, and border formatting. |
| `tables.layout` | `"auto"` adjusts to the available width. `"stacked"` displays field names with their values. |
| `tables.border` | `"rounded"` by default or `"minimal"` for open ASCII dividers. |
| `tables.column_padding`, `tables.min_column_width` | Number of padding columns (default 1) and minimum text width used when fitting columns (default 6). |
| `tables.header_rule`, `tables.in_markdown_fences` | Show a header divider and render tables inside Markdown examples. Both default to true. |
| `block_quotes.style`, `block_quotes.size`, `block_quotes.marker` | Quote format and prefix marker with `text` and `style`. |
| `lists.style`, `lists.size`, `lists.nest_indent` | List format and nesting width. Nesting defaults to two columns. |
| `lists.bullets`, `lists.ordered_suffix`, `lists.checked`, `lists.unchecked`, `lists.marker_style` | Markers by nesting level, numeric suffix, task markers, and marker styling. |
| `horizontal_rules.style`, `horizontal_rules.size`, `horizontal_rules.character` | Divider style, layout, and repeated character. An empty character hides the divider. |
| `links.style`, `links.destination_style`, `links.show_destination` | Label and optional URL styling. The destination is shown by default. |
| `inline_code`, `strong`, `emphasis`, `strikethrough` | Style inline code, bold text, emphasis, and struck text. |

## User messages, reasoning, and feedback

| Key | Value and effect |
| --- | --- |
| `user_message.style`, `user_message.size` | Panel style, spacing, and width for user messages. |
| `user_message.rail.text`, `user_message.rail.style` | Text and style of the left accent rail. Use an empty string to hide it. |
| `user_message.label_style` | Style for `labels.user`. |
| `user_message.markdown` | Boolean, `false` by default. Format Markdown in the user's own prompts. |
| `reasoning.enabled`, `reasoning.expanded` | Show reasoning summaries when available and choose the initial disclosure state. Defaults true and false. |
| `reasoning.label`, `reasoning.style` | Name and style of the reasoning block. |
| `todo.pending`, `todo.in_progress`, `todo.done` | How a row of the model's to-do list looks in each state. Each takes `marker = { text, style }` for the leading mark and `style` for the row. |
| `command_suggestions.enabled` | Boolean, `true` by default. Open the inline menu automatically for a `/` command or an `@` file reference. |
| `command_suggestions.max_rows`, `command_suggestions.empty_text` | Menu height, 1–20 rows, default 6, and text for an empty command list. |
| `command_suggestions.hints` | Up to eight entries with `action` and `label`. Accepts the suggestion actions, `editor.complete_or_focus`, and `editor.submit`. |
| `clipboard_toast.enabled`, `clipboard_toast.text`, `clipboard_toast.style` | Toggle, label, and style of the copy notification. Default enabled with text `"Copied"`. |
| `clipboard_toast.duration_ms` | Display time in milliseconds, 100–10,000, default 1,800. |

[Shipped presentation settings](defaults.md) · [Terminal keys](../guides/terminal-keys.md)
