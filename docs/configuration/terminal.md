# Customize the terminal

## Bind a command or dispatcher

Name an action under `ui.actions` to expose it as a slash command. Bind `command.NAME` to invoke the same action from a key. A dispatcher can appear under several names with different arguments.

```lua
return {
  ui = {
    actions = {
      team = {
        action = "agents.open",
        args = { scope = "profile", sort_by = "name" },
        label = "Choose an agent in this profile",
      },
      everything = {
        action = "agents.open",
        args = { scope = "all", profile_first = true },
        label = "Choose from all agents",
      },
    },
    keys = {
      global = { f7 = "command.team" },
      review = { ["ctrl+y"] = "review.approve" },
    },
  },
}
```

Pickers share `args.query`, `args.sort_by`, and `args.placement`. Sort by `"relevance"`, `"name"`, or `"source_order"`. Use `ui.picker` to set shared defaults. `agents.open` accepts `"all"`, `"profile"`, and `"outside"` scopes. For a binding that cycles agents outside the roster, use `{ action = "agents.cycle", args = { scope = "outside" } }`. Add `direction = "previous"` to cycle in reverse.

Use `ui.keys` for global and focused bindings, including editor modes, editing keys, picker controls and review keys. Set `ui.input = "vim"` for the shipped Vim-style editor mode. Bind `"none"` to mask an inherited key. Set `ui.mouse = false` to let the terminal handle mouse input. For prompt, skill, or sequential workflow commands, use `commands`. For example, define `commands.NAME = { kind = "prompt", prompt = "Summarize the decision and next action." }`. [Shipped commands and keys](../guides/terminal-keys.md)

## Enter a key submap

Bind `submap.enter.NAME` to enter a named set of keys. This example makes Ctrl+K then S open the session picker.

```lua
return {
  ui = {
    keys = {
      global = { ["ctrl+k"] = "submap.enter.navigate" },
      submaps = {
        navigate = {
          label = "Navigation",
          bindings = { s = "sessions.open", c = "context.open" },
        },
      },
    },
  },
}
```

A submap uses one action by default. Set `mode = "sticky"` for a mode that stays active. Bind another submap to create a sequence, use `submap.leave` to return to its parent, or `submap.reset` to return to the ordinary keymap. Set `fallback = true` to pass unbound keys through.

## Display presets

Use `/display` to try a preset in the current conversation. Save preferences in your Lua configuration so they apply on launch and after `/reload`. Alsvith checks every preset, including inactive ones. A rejected reload leaves the previous settings in place.

```lua
return {
  ui = {
    displays = {
      default = "workbench",
      agents = { general = "reading" },
      workspaces = { ["/home/me/src/engine"] = "audit" },
      presets = {
        audit = {
          label = "Inspect changes and track model usage",
          theme = "contrast", layout = "split", placement = "inspector",
          density = "compact", composer_lines = 5,
          markdown = true, line_numbers = true,
          reasoning = "collapsed", tool_preview = 3,
          left = { "policy", "agent", "display" },
          center = { "run" },
          right = { "tokens", "cost", "context", "tasks" },
        },
      },
    },
    keys = {
      global = {
        f6 = { action = "display.open", args = { text = "audit" } },
        f7 = "display.reset",
      },
    },
  },
}
```

Use an existing agent ID and the absolute workspace root as shown by `/context`. A temporary selection takes priority, followed by an exact workspace path, the current agent, then `default`. The first match supplies one preset. Missing fields inherit the base `ui` settings. Omit `default` to keep the base settings on unmatched sessions. The shipped presets are `workbench`, `reading`, and `trace`. You can extend those names in Lua.

Each preset accepts the fields above plus `reading_width` and `slots`. Dimensions and slot lists follow the same limits as the base settings. The three status lists can reference your existing status commands. `placement` sets the fallback [picker placement](#place-pickers). `reasoning` accepts `"hidden"`, `"collapsed"`, or `"expanded"` and controls summaries provided by the model. Manually toggled entries keep their disclosure state.

Choosing a display clears the temporary layout for that conversation. A temporary `/theme` selection remains in effect across conversations until reset or exit. Use **From configuration** in the theme picker to see the display's own colors. A temporary display choice lasts while the conversation stays open in this process. Closing the program never rewrites your Lua file.

## Arrange panels and status

Choose a layout with `/layout` or set `ui.layout` in Lua. This grid puts an inspector beside the transcript on larger screens and falls back to the built-in conversation layout on smaller screens.

```lua
return {
  ui = {
    layout = "desk",
    layouts = {
      desk = {
        columns = { { fill = 4, min = 42 }, { fill = 1, min = 30 } },
        rows = { "fill", "content", "content" },
        column_gap = 2,
        min_width = 100,
        min_height = 24,
        fallback = "conversation",
        panels = {
          transcript = { row = 1, column = 1 },
          inspector = { row = 1, column = 2 },
          composer = { row = 2, column = 1, column_span = 2 },
          status = { row = 3, column = 1, column_span = 2 },
        },
      },
    },
    picker = { placement = "inspector" },
    status = { left = { "workspace" }, right = { "model", "policy" } },
  },
}
```

Rows and columns start at 1. A number uses fixed cells, `"fill"` shares remaining space, and `"content"` sizes a row to fit its contents. Each layout needs a transcript and composer. Add a header, status, hints, inspector, or panels that display named `ui.presentation.components`. The inspector needs at least 30 columns and eight rows to hold a picker. Use F3 to move focus between the dock and conversation. Pick **From configuration** in `/layout` to clear a temporary layout selection.

The default `adaptive` layout shows the start screen, then adds a live inspector when the conversation area has at least 120 columns, the terminal has at least 20 rows, and eight transcript rows fit. The inspector shows the current agent, access policy, request usage, and active work. `conversation` uses the full width for the transcript. `split` opens the inspector starting at 90 columns. Dockable pages can take its place and open fullscreen at smaller sizes. `compact` uses a single draft row. `transcript` also removes the header. `focus` caps text at 88 columns unless you supply `reading_width`, hiding the header and idle hints. Pending approvals and questions still show controls.

### Place pickers

`popup` opens a focused picker over the conversation. Under 52 columns or 16 rows it becomes fullscreen, keeping the query and selection. Set `popup_width` from 44 to 144 columns and `popup_height` from 10 to 36 rows. The default limits are 88 columns and 18 rows, including padding or a border. `inspector` docks a picker where the layout has room. `fullscreen` gives the full screen to the picker.

`args.placement` takes precedence over `ui.picker.placements.NAME`, followed by `ui.picker.placement` as resolved by the current display preset. The command palette ships as a popup and the task list uses the inspector. Pickers opened to complete a range in the draft use fullscreen. Picker names match `ui.keys.pickers`. For example, this keeps the palette fullscreen and opens the session browser in a popup.

```lua
return {
  ui = {
    picker = {
      placements = { commands = "fullscreen", sessions = "popup" },
      popup_width = 72,
      popup_height = 14,
      command_pins = { "sessions", "tasks", "diff" },
    },
  },
}
```

`command_pins` orders up to 16 named commands ahead of the rest of the relevance-sorted palette. Use names without the leading slash. Search matches still rank by relevance. Alsvith omits pins for commands that are unavailable in the current catalog. Set `command_pins = alsvith.array({})` to restore alphabetical order before searching.

### Status commands

A status command adds a module that shows what a program of your own prints, such as the state of a build or the ticket you are working on. Name it under `ui.status.commands` and place the name in a group.

```lua
return {
  ui = {
    status = {
      right = { "model", "context", "ticket" },
      commands = {
        ticket = { argv = { "sh", "-c", "git config branch.$(git branch --show-current).ticket" }, interval_seconds = 30 },
      },
    },
  },
}
```

The command runs as you, outside the sandbox, in the workspace folder or, without a workspace, the folder Alsvith started in. It starts again every `interval_seconds` while the module is shown, and is stopped after `timeout_seconds`. The module shows the first line of the command's output that has text, up to 80 characters. When the command fails or takes too long, the module reads `NAME unavailable`. The command can read `ALSVITH_SESSION`, `ALSVITH_PROFILE`, `ALSVITH_MODEL` and `ALSVITH_WORKSPACE`. A command's name uses up to 40 letters, digits, hyphens or underscores and differs from the built-in modules, and up to 16 commands are accepted.

## Set colors and display behavior

Choose a theme with `/theme` or set `ui.theme` in Lua. Alsvith ships `terminal` for dark terminals, `light` for light ones, `contrast` with bright colors, `default` with your terminal's own colors, and `mono` without colors. Define more under `themes.NAME`. A choice made with `/theme` lasts until you quit or pick **From configuration**. Conversations use the terminal width by default. Set `ui.reading_width` for a narrower reading column and `ui.composer_lines` for the draft height. Use `ui.status.left`, `center`, and `right` for status indicators such as `agent`, `model`, `policy`, and `usage`.

Use `ui.presentation.labels` to change display labels and `ui.presentation.command_suggestions` for the inline suggestion menu. `ui.reviews.auto_open` and `ui.questions.auto_open` control when a pending interaction opens. `ui.tools` controls default disclosure of tool details by name. [Shipped settings](defaults.md)

## Respond to terminal events

Use `ui.hooks` for bounded presentation actions on supported lifecycle events. This hook shows a notice after a foreground turn settles.

```lua
return {
  ui = {
    hooks = {
      {
        on = "run_completed",
        visibility = "foreground",
        effect = { kind = "notice", text = "Turn settled" },
      },
    },
  },
}
```

Hooks can observe model start and retry, a requested review, a finished tool, or a settled turn. They can match a profile and visibility. Effects can display a notice, ring a bell, or follow the foreground transcript. A script receives event metadata and returns one of those actions. Plan and tool decisions use the active policy. Use `notifications.completion = "bell"` for the built-in notification when a turn settles in another open conversation. Validate the file with `alsvth config check` before reloading. [Permissions and data](../safety.md)

## Terminal options

| Key under `ui` | Value and default | Effect |
| --- | --- | --- |
| `displays` | Presets and scope mappings | [Set persistent display preferences](#display-presets). |
| `theme` | `"terminal"`, `"light"`, `"contrast"`, `"default"`, `"mono"`, or a name under `themes`. Default `"terminal"` | Select a terminal palette. `default` and `mono` are built in and cannot be redefined. |
| `layout` | `"adaptive"`, `"conversation"`, `"compact"`, `"split"`, `"focus"`, `"transcript"`, or a custom grid. Default `"adaptive"` | Select the startup arrangement. |
| `layouts` | Map of layout names to grids | Place built-in panels and custom components. |
| `input` | `"standard"` or `"vim"`. Default `"standard"` | Choose the composer editing mode. |
| `mouse` | Boolean, `true` | Capture mouse input for shortcuts, scrolling, focus, and copying. |
| `enhanced_keys` | Boolean, `true` | Ask the terminal to report modified keys, so that Shift+Enter differs from Enter. Turn it off if your terminal prints stray characters at startup. |
| `editor` | Optional executable and argument list | Choose the external editor. When omitted, look up `VISUAL` and then `EDITOR`. |
| `shell.enabled` | Boolean, `true` | Run a draft that starts with the prefix as a command of your own. |
| `shell.prefix` | Text of 1 to 8 bytes that starts with neither a space, `/` nor `@`. Default `"!"` | Mark a draft as a command. |
| `shell.command` | Optional executable and argument list | Choose the program that receives the command as its last argument. When omitted, run `$SHELL -c`, or `sh -c` without `SHELL`. On Windows, run `%COMSPEC% /C`, or `cmd /C`. |
| `shell.pause` | Boolean, `true` | Wait for Enter after the command so that its output can be read. |
| `shell.share` | Boolean, `false` | Put the command's output in the draft behind a placeholder, so that the next turn shows it to the model. |
| `shell.share_placeholder` | 1 to 80 characters on one line. Default `"[Output of {command} +{lines} lines]"` | Name shared output. `{command}` gives the command's first 40 characters and `{lines}` the output's line count. |
| `paste.attach_extensions` | Up to 32 extensions of letters and digits without the dot, `{ "png", "jpg", "jpeg", "gif", "webp", "pdf" }` | Attach the files a paste names, as a terminal pastes files dropped on it, when the paste holds only paths of such files inside the workspace. Matching ignores case. `{}` keeps every pasted path as text. |
| `paste.collapse_lines` | 0–10000, `10` | Show a paste with more lines than this as a placeholder in the draft. The full text replaces the placeholder when the draft is sent or opened in the external editor. `0` inserts every paste as it is. |
| `diff.command` | A program and arguments, at most 32 | Show what the command prints in `/diff` instead of Git's comparison of the workspace folder with the last commit. It runs as you in the workspace folder, and an exit status of 0 or 1 counts as success. |
| `diff.untracked` | Boolean, `true` | Show the files Git does not track or ignore as added. Up to 200 are shown. |
| `find.limit` | 1 to 2,000, default 200 | List at most this many messages in `/find`. |
| `find.newest_first` | Default `true` | List the newest matching messages first. `false` lists them in conversation order. |
| `diff.max_bytes` | 4,096 to 16,777,216 bytes, default 1,048,576 | Cut `/diff` at a line past this size and say how much is left out. A larger untracked file is named, not shown. |
| `mentions.mcp_resources` | Boolean, `true` | List the resources of connected MCP servers for an `@` word. [Resources](mcp.md#resources) |
| `mentions.resource_placeholder` | 1 to 80 characters on one line. Default `"[@{mention} +{lines} lines]"` | Name a resource's text in the draft. `{mention}` gives `SERVER:NAME` and `{lines}` the text's line count. |
| `paste.picture_commands` | Up to 8 commands, each a program and up to 31 arguments. Default `{ { "wl-paste", "--type", "image" }, { "xclip", "-selection", "clipboard", "-target", "image/png", "-out" } }` | Read the picture on the clipboard for Ctrl+V and `/picture`. Alsvith tries the commands in order and takes the first PNG, JPEG, GIF or WebP picture of up to 5 MiB that one prints within five seconds. A program that is not installed is skipped. `{}` turns picture pasting off. |
| `paste.picture_name` | 1 to 60 characters on one line that include `{number}`. Default `"pasted picture {number}"` | Name a pasted picture for the model and in the transcript. `{number}` counts the pictures waiting to be sent. |
| `paste.placeholder` | 1 to 80 characters on one line that include `{number}`. Default `"[Pasted text #{number} +{lines} lines]"` | Name a collapsed paste. `{number}` counts the pastes in the draft and `{lines}` gives the paste's line count. |
| `reading_width` | 40–240 columns or `alsvith.null`. Default `alsvith.null` | Cap the reading column or use the available width. The start screen has its own width. |
| `composer_lines` | 2–12 rows, default 7 | Limit the expanded composer height. |
| `picker.sort_by` | `"relevance"`, `"name"`, or `"source_order"`. Default `"relevance"` | Set picker ordering unless the invocation supplies its own sort. |
| `picker.placement` | `"fullscreen"` or `"inspector"`. Default `"fullscreen"` | Choose where a picker opens. An undersized inspector falls back to fullscreen. |
| `picker.name_share` | Integer from 20 to 80, default 60 | Cap the name column of a picker at this share of the row, in percent. Shorter names take only the room they need and leave the rest to the detail. |
| `picker.show_keys` | Boolean, `true` | Show the key bound to each command in the command palette. |
| `reviews.auto_open`, `questions.auto_open` | `"local"`, `"always"`, or `"manual"`. Default `"local"` | Open prompts for the active local turn, every eligible prompt, or on an explicit request. |
| `reviews.placement`, `questions.placement` | `"inline"` (default) or `"fullscreen"` | Set each prompt independently. Inline keeps the transcript above the prompt when at least two conversation rows and a divider fit. Fullscreen dedicates the terminal to the prompt. |
| `status.left`, `status.center`, `status.right` | Lists of status modules | Arrange the indicators in three groups. |
| `status.commands.NAME` | A command with `argv`, `interval_seconds` from 1 to 3,600, default 10, and `timeout_seconds` from 1 to 30, default 2 | Add the status module `NAME`, which shows the first line the command prints. [Status commands](#status-commands) |
| `tools.NAME` | `"collapsed"` or `"expanded"` | Set transcript detail disclosure for a tool. Use `tools.default` for the default disclosure. The shipped settings expand `todo_update`. |
| `keys`, `actions` | Keymaps and command definitions | [Keys and actions](terminal-actions.md) |
| `hooks` | List of event handlers | Start a terminal action on a matching lifecycle event. |
| `presentation` | Display settings | [Presentation and Markdown](presentation.md) |
| `onboarding` | Provider wizard settings | [Setup wizard](onboarding.md) |

Status modules show `archive` and `imported` flags, `workspace`, the workspace's Git `branch`, `profile`, `agent`, `policy`, editing `mode`, `run` state, `model`, `effort`, `context` usage, `todo` progress while the model's list has open items, active `tasks`, running background `processes`, or latest request `usage`. The `branch` module names the checked-out branch, or the start of the commit when no branch is checked out, and follows a change within two seconds.

For the latest model request, `tokens` shows input and output counts, `cost` the estimated USD charge when pricing is available, and `latency` elapsed milliseconds. **Reserved** distinguishes token reservations from provider counts. The existing `usage` combines accumulated output and the latest estimated charge. Add `queue` for pending requests or `display` for the active preset.

Set `themes.NAME.label` to describe the theme in `/theme`, in up to 80 characters. Set `accent` for highlights, `muted` for secondary text, `warning` for warnings, `danger` for tool errors and diff deletions, and `success` for successful states and diff additions. The palette accepts terminal color names and RGB hex.

- `composer_background` and `composer_foreground` style the input surface.
- `panel_background` and `panel_foreground` style approval cards, popup pickers, and user messages. Omitted panel colors inherit the corresponding composer colors. Set `panel_background = "default"` for a terminal-background panel with a border around popups.
- `selection_background` and `selection_foreground` style highlighted choices. Omitted selection colors use the corresponding composer colors. If the selection has no background color, it uses reverse video.
- `diff_added_background` and `diff_removed_background` shade changed rows in reviews, tool output, and `/diff`. Omit these fields in a custom theme or set them to `"default"` to use foreground colors and `+`/`-` signs. The shipped `contrast` theme uses this treatment.

RGB fills are approximated on 256-color terminals. RGB panel and diff fills fall back to the terminal background on 16-color terminals. `NO_COLOR` and `mono` use text, borders, and reverse video for emphasis.

### Grid options

| Key under `ui.layouts.NAME` | Value and effect |
| --- | --- |
| `columns`, `rows` | Ordered track lists. Each track is a fixed cell count, `"fill"`, `"content"`, or `{ fill = WEIGHT, min = CELLS }` for a weighted flexible track with a minimum size. |
| `column_gap`, `row_gap` | Optional gaps in terminal cells, default 0. |
| `min_width`, `min_height` | Optional minimum dimensions before using the fallback. |
| `fallback` | Layout to use when the grid cannot fit. Default `"conversation"`. |
| `panels.NAME.row`, `panels.NAME.column` | Required 1-based origin. |
| `panels.NAME.row_span`, `panels.NAME.column_span` | Number of occupied tracks, default 1. |
| `panels.NAME.components` | Ordered presentation components for a custom panel or inspector. |

Place `transcript` and `composer` in every custom grid. Optional built-in panels include `header`, `status`, `hints`, and `inspector`.

### Hook and notification options

Each `ui.hooks` table has required `on` and `effect`, optional `profile`, and `visibility` of `"any"`, `"foreground"`, or `"background"`. Visibility defaults to any. Events are `model_started`, `model_retry_scheduled`, `model_fallback`, `review_requested`, `tool_finished`, `run_completed`, `run_failed`, and `run_cancelled`.

Set `effect.kind` to `"notice"` with `text`, `"bell"`, `"follow_transcript"`, or `"script"` with Lua `code`. A script reads `event.name`, `event.profile`, `event.foreground`, and optional `event.tool` and `event.status`. Return `nil` or an `action` table with `"notice"` and `text`, `"bell"`, or `"follow_transcript"`. Follow applies to the foreground transcript.

`notifications.completion` accepts `"status"` by default, `"bell"` for an audible background completion, or `"none"` for silent completion. Completion notices carry status information.

`notifications.unfocused` decides how Alsvith reaches you while its terminal window is in the background. It has one table for each event: `approval` and `question` for a request that starts to wait for you, and `finished` and `failed` for a turn that ends. In each table, `alert` is `"desktop"` for a desktop notification through the terminal, `"bell"` for the terminal bell, or `"none"`. `text` is the notification's wording, where `{title}` stands for the conversation's title. The shipped text leaves the title out. Alsvith alerts you only in a terminal that reports when its window loses focus.

```lua
return {
  notifications = {
    unfocused = {
      approval = { text = "{title} needs an approval" },
      finished = { alert = "bell" },
    },
  },
}
```
