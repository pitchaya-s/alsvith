# Keys and actions

## Keymaps

All keymaps live under `ui.keys`. Set a key to an action string or to `{ action = ACTION, args = { ... } }`. Use `"none"` to mask an inherited key. Bind `command.NAME` to reuse a named slash command.

| Keymap | When it applies |
| --- | --- |
| `global` | Conversation-wide shortcuts. |
| `insert`, `normal` | Composer insert and Vim-style normal modes. |
| `transcript` | Focused transcript navigation. |
| `picker` | Shared picker shortcuts. |
| `pickers.NAME` | Overrides for one picker. |
| `review` | Action and restore previews with approval controls. |
| `question` | Model question forms. |
| `plan` | Saved plan details and the revision editor. |
| `organization` | Session labels, folders, tags, and archive form. |
| `detail` | Read-only detail views. |
| `suggestions` | Inline command and file suggestions while the menu is open. Its entries take action strings. |
| `editing` | Cursor movement and deletion while you type in the composer, a plan revision, or a session organization field. Its entries take [edit names](#editing-keys). |
| `editing_normal` | The same edits in the composer's Vim-style normal mode. |
| `submaps.NAME` | A named set of keys entered with `submap.enter.NAME`. |

Picker names are `commands`, `sessions`, `history`, `forks`, `rewinds`, `timeline`, `branches`, `tasks`, `reviews`, `grants`, `edits`, `checkpoints`, `questions`, `plans`, `queue`, `providers`, `models`, `effort`, `layouts`, `themes`, `displays`, `profiles`, `agents`, `policies`, `files`, `workspaces`, `tools`, `mcp`, `skills`, and `find`.

Use lowercase key names. Combine modifiers in `ctrl`, `alt`, `shift` order, as in `"ctrl+alt+y"`. Bind single characters, `f1` through `f12`, `space`, `enter`, `tab`, `escape`, the four arrows, `home`, `end`, `pageup`, `pagedown`, `backspace`, `delete`, `wheelup`, `wheeldown`, or `rightclick`. Ctrl+C and Ctrl+D have reserved behavior. Approval and form decisions require a keypress.

Each submap has `bindings`, optional `label`, `mode` of `"once"` or `"sticky"`, and `fallback`. The default once mode ends after one action, and the default `fallback = false` keeps unbound keys within the submap. Set `fallback = true` to pass them to ordinary keymaps. [Key submap example](terminal.md#enter-a-key-submap)

## Named slash actions

Set `ui.actions.NAME` to a table. This makes `/NAME` available and lets keys call it through `command.NAME`. Several names can use the same dispatcher with different arguments.

| Field | Value and effect |
| --- | --- |
| `action` | Dispatcher name, such as `"agents.open"`. Required for a new action. |
| `label` | Display text in the command list. Required for a new action. |
| `args` | Optional arguments for this invocation. Set `alsvith.null` to clear inherited arguments. |
| `enabled` | Boolean, `true` by default. Include it in command discovery and accept its name. |
| `takes_argument` | Boolean, `false` by default. Selecting it from the palette prepares a text argument. |
| `aliases` | List of additional slash names using this invocation. |

## Dispatcher arguments

The same argument table works in a key binding or named slash action. Use `config check` to validate a combination and `config explain ui.actions.NAME.args` to inspect the result.

| Argument | Accepted by | Values and effect |
| --- | --- | --- |
| `query` | Searchable pickers | Seed the search text. |
| `sort_by` | Searchable pickers | `"relevance"`, `"name"`, or `"source_order"`. Omit to use `ui.picker.sort_by`. |
| `placement` | Searchable pickers | `"fullscreen"`, `"inspector"`, or `"popup"`. Omit to use the [configured picker placement](terminal.md#place-pickers). |
| `text` | Direct entry actions | Supply a name, path, prompt, or other text used by the action. Explicit slash text takes precedence. |
| `scope` | `agents.open`, `agents.cycle` | `"all"`, `"profile"`, or `"outside"`. The picker defaults to all and cycling defaults to the profile. |
| `profile_first` | `agents.open` | Group the roster first in the full picker. The shipped `/agents` uses `true`. |
| `children` | `tasks.open` | `"recent"` (default), `"active"`, or `"hidden"` for delegated child tasks. |
| `list` | `review.open`, `question.open` | Open the list when a single pending prompt could open directly. |
| `prune` | `checkpoints.open` | Include eligible extra files in the restore preview. |
| `conversation` | `session.timeline` | `"turns"` for earlier turns or `"saved"` for retained conversation views. |
| `include_conversation` | `session.rewind` | Include a history switch with the workspace rewind preview. |
| `stage_prompt` | `session.timeline`, or `session.rewind` with `include_conversation = true` | Stage an eligible earlier prompt in the composer. |
| `delivery` | `editor.submit`, `session.plan`, `plan.apply`, `plan.submit_revision` | `"on_demand"` for the open terminal or `"background"` for the supervisor. |
| `list_scope` | `sessions.open`, `tasks.open` | `"workspace"` or `"global"`. Tasks also accept `"session"`. |
| `archive` | `sessions.open` | `"active"`, `"archived"`, or `"all"`. |
| `folder` | `sessions.open` | Filter by session folder. |
| `tags` | `sessions.open` | List of session tags to match. |
| `direction` | `agents.cycle`, `picker.move`, `view.scroll`, `question.move`, `question.scroll` | `"next"` or `"previous"`. |
| `steps` | Move and scroll actions above | Positive step count, default 1. |
| `ttl_seconds` | `review.remember` | Requested grant lifetime, default 900 seconds, within the policy cap. |
| `grant_scope` | `review.remember` | `"session"` by default or `"request"` for one originating request and recovery. |

Picker arguments cover commands, sessions, tasks, queue, history, tools, MCP, skills, providers, models, effort, layouts, themes, displays, profiles, agents, policies, reviews, grants, edits, checkpoints, forks, rewinds, branches, timeline, questions, plans, file attachment, skill selection, and workspace selection. Direct `text` is available for choosing a provider, model, effort, layout, theme, display, policy, or agent, attaching a file or skill, resuming, exporting, importing, organizing, planning or steering a session, saving a note or checkpoint, and submitting a prompt.

## Dispatcher catalog

| Actions | Behavior |
| --- | --- |
| `commands.open`, `sessions.open`, `workspace.open`, `tasks.open`, `queue.open`, `history.open` | Open the corresponding navigation or activity picker. |
| `display.open`, `display.reset` | Choose a display preset or return to the configured selection. Accepts picker arguments or a preset name in `text` on open. |
| `provider.open`, `model.open`, `effort.open`, `profile.open`, `layout.open`, `layout.reset`, `theme.open`, `theme.reset` | Select or reset an inference, profile, layout, or theme setting. |
| `agents.open`, `agents.select`, `agents.cycle`, `policy.open`, `policy.cycle` | Browse, choose, or cycle agents and policies. |
| `tools.open`, `mcp.open`, `skills.open`, `skill.use` | Inspect tool access or manage and apply integration choices. |
| `review.open`, `grants.open`, `question.open`, `plan.open` | Browse proposed actions, reusable approvals, pending questions, and saved plans. |
| `edits.open`, `checkpoints.open`, `checkpoint.save` | Inspect recorded changes or review and create checkpoints. |
| `session.new`, `session.resume`, `session.branch`, `session.fork`, `session.branches` | Start, reopen, branch from the current history, fork from an earlier prompt, or browse related sessions. |
| `session.rewind`, `session.timeline`, `session.redo` | Preview a rewind, choose an earlier conversation view, or preview reapplying a rewind. |
| `session.organize`, `session.rename`, `session.move`, `session.tag`, `session.untag`, `session.archive`, `session.unarchive` | Edit saved session organization. |
| `session.export`, `session.import` | Transfer a session bundle. |
| `session.steer`, `session.plan`, `session.pause`, `session.continue` | Correct a live turn, draft a plan, hold a turn, or resume it. |
| `source.attach`, `source.clear`, `memory.open`, `memory.save`, `context.open`, `context.compact` | Select prompt sources, browse and save notes, inspect model context, or compact it. |
| `diff.open` | Show the workspace's uncommitted changes. |
| `session.code_review` | Review Git changes with a read-only model turn. Takes the same arguments as `/code-review`. |
| `picture.paste` | Attach the picture on the clipboard to the next message. |
| `processes.open`, `processes.stop` | Show the commands the model left running, or stop one by number, or `all`. |
| `editor.external`, `editor.submit`, `editor.newline`, `editor.undo`, `editor.redo`, `editor.complete_or_focus` | Edit in a configured program, send a prompt, insert a newline, navigate the edit history, or complete input and move focus. |
| `shell.run` | Run the argument as a command of your own on the terminal, under `ui.shell`. |
| `history.previous`, `history.next` | Step through stored prompts in the composer. |
| `transcript.next`, `transcript.previous`, `transcript.first`, `transcript.follow` | Select adjacent messages, jump to the beginning, or follow new output. |
| `transcript.scroll_up`, `transcript.scroll_down`, `transcript.page_up`, `transcript.page_down`, `transcript.older_page`, `transcript.newer_page` | Move within the transcript or load neighboring history pages. |
| `transcript.copy`, `transcript.toggle`, `transcript.open_source` | Copy text or a link, toggle a selected detail, or open a selected source. |
| `transcript.find` | Find a message in this conversation and show the transcript around it. The argument or `query` seeds the words. |
| `picker.move`, `picker.accept`, `picker.dismiss`, `picker.clear_query`, `picker.delete_query_char` | Navigate, choose, close, or edit a picker query. |
| `picker.toggle`, `picker.cancel`, `picker.organize`, `picker.edit`, `picker.reconnect` | Run the applicable toggle, cancellation, organization, editing, or reconnect action on a picker item. |
| `focus.toggle`, `panel.focus`, `submap.enter.NAME`, `submap.leave`, `submap.reset` | Move focus or change the active key submap. |
| `config.reload`, `application.quit` | Reload the Lua file or close the terminal interface. |

### Focused view actions

| Scope | Actions |
| --- | --- |
| Review | `review.approve`, `review.decline`, `review.remember` decide or grant reuse for an effect. |
| Question | `question.move`, `question.scroll` navigate. `question.toggle` selects an option, `question.mode` switches answer entry, and `question.newline` inserts a newline. `question.previous`, `question.accept`, and `question.skip` move through or settle the form. |
| Plan | `plan.apply`, `plan.discard`, `plan.revise`, `plan.submit_revision` apply, discard, or revise a draft. `editor.newline`, `editor.undo`, and `editor.redo` apply to revision text. |
| Organization | `organization.next`, `organization.previous` move between fields. `organization.toggle_archive` flips the archive state and `organization.save` commits changes. |
| Inline suggestions | `suggestions.previous`, `suggestions.next`, `suggestions.page_previous`, `suggestions.page_next` move the highlight. `suggestions.accept` puts the highlighted row in the draft and `suggestions.dismiss` closes the menu. |

### Editing keys

`ui.keys.editing` and `ui.keys.editing_normal` map a key to one edit. A key bound in `global`, `insert`, or `normal` runs that action instead.

| Edits | Behavior |
| --- | --- |
| `left`, `right`, `word_left`, `word_right`, `line_start`, `line_end` | Move the cursor. |
| `up`, `down` | Move one row. From the first or last row, step to the previous or next stored prompt. |
| `delete_left`, `delete_right`, `delete_word_left`, `delete_word_right` | Delete a character or a word beside the cursor. |
| `delete_to_whitespace` | Delete back to the previous space, taking punctuation with the word. |
| `delete_to_line_start`, `delete_to_line_end` | Delete to the edge of the line. At the edge, join the neighboring line. |
| `undo` | Undo the last change to the draft. |
| `normal_mode`, `insert_mode`, `append`, `start_command` | Change the Vim-style mode. `append` enters insert mode after the cursor and `start_command` enters it with a `/`. `normal_mode` applies only with `ui.input = "vim"`. |
| `none` | Mask a shipped key. |

A key in `editing` needs Ctrl or Alt when it would otherwise type a character.

```lua
return {
  ui = {
    keys = {
      editing = {
        ["ctrl+u"] = "none",
        ["ctrl+o"] = "delete_to_line_start",
      },
    },
  },
}
```

Focused detail and form keymaps can use `view.scroll` and `view.dismiss`. Plan and detail keymaps can also bind `panel.focus`. The executable ships a complete starting keymap. [Shipped terminal keys](../guides/terminal-keys.md)
