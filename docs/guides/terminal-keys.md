# Terminal commands and shortcuts

Type `/` at the start of a draft to find enabled commands, or `@` before a word to find workspace files and MCP resources. Tab completes the highlighted suggestion. F1 or Ctrl+P opens the command palette over the conversation when space allows. Use the standard editor's cursor and word-editing keys to fix a picker query in place. Picker-specific bindings take priority. The terminal shows the active controls in pickers and forms.

## Change the session's setup

| Command | What it does |
| --- | --- |
| `/provider` | Switch connections or choose **Connect a provider** to add another one. |
| `/model [ID]` | Browse the current connection's models or select a model by ID. |
| `/effort [LEVEL]` | Choose reasoning effort. Use `/effort default` to leave it to the model provider. |
| `/workspace` | Choose a folder, a workspace sharing scope, or personal mode. |
| `/profile` | Load a preset. You can change its selections afterward. |
| `/agents`, `/agent` | Choose an agent. The active profile's roster appears first. |
| `/policy [NAME]` | Choose the approval policy. Tab cycles policies while composing. |
| `/display [NAME]` | Switch display presets in this conversation. Choose **From configuration** to restore the workspace, agent or default preset. |
| `/layout [NAME]` | Choose a layout for the open terminal. Select **From configuration** to reset the temporary choice. |
| `/theme [NAME]` | Choose a color theme until you quit. The highlighted theme shows at once, and Esc keeps the current one. Select **From configuration** to return to `ui.theme`. |
| `/reload` | Read the configuration again and apply a valid change. |
| `/NAME [ARGUMENTS]` | Run a [prompt file](../configuration/automation.md#prompt-files) or a [named command](../configuration/automation.md#named-commands). The menu lists them with their descriptions. |
| `/SERVER:PROMPT [ARGUMENTS]` | Send a connected MCP server's prompt as your turn. [Use a server's prompts](mcp.md#use-a-servers-prompts) |

## Compose a request

| Command | What it does |
| --- | --- |
| `/commands`, `/help` | Open the command palette. It lists each command with its description and the key bound to it. |
| `/init [FOCUS]` | Ask the model to read the workspace and write or update `AGENTS.md`, the guide that later conversations receive. |
| `/history` | Search previous prompts and bring one back to the draft. |
| `/edit` | Open the draft in the configured external editor. |
| `/shell COMMAND` | Run a command of your own in the workspace folder. A draft that starts with `!` does the same. |
| `/attach [PATH]` | Choose a permitted workspace text file or attach it by path. |
| `/clear-attachments` | Remove selected sources from the draft. |
| `/context` | Inspect model, reasoning, workspace scope, context usage, and sources. |
| `/diff` | Show the workspace's uncommitted changes, new files included. |
| `/code-review [working [FOCUS] \| base REVISION [FOCUS] \| commit REVISION [FOCUS]]` | Ask the model to review a Git change set with read-only tools. |
| `/find [WORDS]` | Find your messages and the model's answers in this conversation that contain each word. |
| `/picture` | Attach the picture on the clipboard to the next message. |
| `/processes` | Show the commands the model left running, with their latest output. |
| `/stop-process NUMBER` | Stop a command the model left running. `/stop-process all` stops every one. |
| `/compact` | Request compaction of earlier context for the settled conversation. |
| `/tools` | Browse tool availability, inspect permissions, and adjust the current selection. |
| `/skills` | Browse discovered skills and groups and adjust the current selection. |
| `/skill NAME` | Apply a skill to the next turn. Choose a path to select a particular source. |
| `/mcps` | Inspect, enable, disable, or reconnect MCP servers for this session. |
| `/memory` | Browse notes available in the current scope. |
| `/remember` | Save a note. Enter a title and the note text separated by a pipe. |
| `/copy` | Copy the selected transcript entry or the latest message. |

## Supervise work

| Command | What it does |
| --- | --- |
| `/background PROMPT` | Save a request for the local queue supervisor. |
| `/tasks` | Inspect active requests and child tasks. |
| `/queue` | Find saved requests and start, withdraw, or recover eligible work. |
| `/review` | Inspect actions or changes awaiting your decision. |
| `/grants` | Inspect or revoke reusable approvals. |
| `/questions` | Answer pending model questions. |
| `/plan PROMPT` | Draft a plan under the selected planning limits. |
| `/plans` | Inspect, revise, discard, or approve a saved draft. |
| `/pause` | Hold the active turn at its next safe boundary. |
| `/continue` | Release a paused turn. |
| `/steer MESSAGE` | Send a correction to the active turn. |
| `/quit` | Close the terminal interface. |

[Plans and background work](automation.md) · [Request execution settings](../configuration/execution.md)

## Find and organize sessions

| Command | What it does |
| --- | --- |
| `/new` | Open a new conversation under the current settings. |
| `/sessions` | Find saved conversations and reopen one. |
| `/archives` | Browse archived conversations. |
| `/resume SESSION_ID` | Open one saved session by ID. |
| `/organize` | Edit the session's title, folder, tags, and archive state. |
| `/rename [TITLE]` | Change the conversation's title or open the organization form. |
| `/archive` | Move the conversation out of active lists. |
| `/unarchive` | Return the conversation to active lists. |
| `/branch` | Create a separate conversation through the latest settled turn. |
| `/branches` | Browse the related conversation family. |
| `/fork` | Branch before an earlier prompt and bring eligible text back to the composer. |
| `/rewind-chat` | Review switching the active conversation to before an earlier prompt. |
| `/timeline` | Browse preserved history views and preview switching to one. |
| `/export PATH` | Save a portable conversation bundle to a new file. |
| `/import PATH` | Open a portable bundle as a conversation under the selected settings. |

## Review workspace recovery

| Command | What it does |
| --- | --- |
| `/checkpoint NAME` | Save a named snapshot of eligible workspace files. |
| `/checkpoints` | List checkpoints and preview restoring one. |
| `/edits` | Inspect or restore a recorded workspace edit. |
| `/rewind` | Preview undoing captured workspace changes from a selected turn onward. |
| `/rewind-all` | Preview undoing captured workspace changes and switching the conversation together. |
| `/redo` | Preview reapplying a rewind, including its saved history view when one was changed. |

[Conversations and recovery](conversations.md#branch-rewind-and-restore)

## Keyboard and mouse

These are the shipped shortcuts. The focused composer, transcript, picker, or form determines the action for repeated keys.

### Compose, copy, and move focus

| Input | Use |
| --- | --- |
| Enter | Submit the draft. |
| Shift+Enter, Ctrl+J | Insert a line break. Shift+Enter needs a terminal that reports modified keys, such as kitty, Ghostty, foot, or Alacritty. Ctrl+J works everywhere. |
| Ctrl+Z, Alt+Z | Undo or redo draft edits. |
| Ctrl+A, Ctrl+E | Move to the start or end of the line. |
| Alt+B, Alt+F, Ctrl+Left, Ctrl+Right | Move back or forward one word. |
| Ctrl+W | Delete back to the previous space. |
| Alt+Backspace, Alt+D | Delete the word before or after the cursor. |
| Ctrl+U, Ctrl+K | Delete to the start or end of the line. |
| Alt+Up, Alt+Down | Cycle through earlier and later prompts. |
| Alt+E | Edit the draft in your external editor. |
| Ctrl+V | Attach the picture on the clipboard to the next message. |
| F1, Ctrl+P | Open the command palette. |
| Ctrl+R | Open prompt history. |
| Ctrl+F | Find a message in this conversation. |
| F2, F4 | Open pending reviews or questions. |
| F3 | Move focus between the conversation and the open docked panel. |
| Ctrl+T | Open task activity in the inspector when space allows. |
| Tab | Complete the highlighted suggestion. Without a suggestion menu, cycle approval policies. |
| Ctrl+Space | Complete an inline suggestion, open the matching picker, or change focus. |
| Page Up, Page Down | Scroll the transcript by a page. |
| Alt+Page Up, Alt+Page Down | Browse older or newer transcript history pages. |
| Ctrl+End | Follow the latest output. |
| Mouse wheel | Scroll the focused content under the pointer. |
| Alt+Y, right-click | Copy text or the selected link URL. |
| Ctrl+C | Interrupt a running turn or restore operation. |
| Ctrl+D | Request exit from the conversation view. |

The cursor and deletion keys come from `ui.keys.editing`, and the Vim-style normal mode keys from `ui.keys.editing_normal`. [Editing keys](../configuration/terminal-actions.md#editing-keys)

With the transcript focused, use Up or K for the previous entry and Down or J for the next entry. Home or G jumps to the beginning, End follows the latest reply, Enter or Space toggles the selected detail, O opens its source, and Y copies it. [Terminal controls](terminal.md)

### Pickers and inline suggestions

Use Up and Down to move, Page Up and Page Down to move by a group of results, and Esc to close the picker or suggestion menu. In a picker use Enter or Tab to accept, Backspace to delete one query character, and Ctrl+U to clear the query. The mouse wheel moves through results. In the workspace picker, use Enter to accept.

| Picker | Extra shortcut |
| --- | --- |
| Sessions, branches | Ctrl+E opens organization for the selection. |
| Tasks, queue | Ctrl+X cancels or withdraws the selected request. |
| Grants | Ctrl+X revokes the selected reusable approval. |
| Checkpoints | Ctrl+T toggles whether the restore preview includes eligible extra files. |
| Tools | Space toggles the selected tool. |
| MCP | Space toggles the server, Ctrl+R reconnects it, and Ctrl+E edits the session's MCP settings. |
| Skills | Space toggles the selection and Ctrl+E edits the session's skill settings. |

### Focused details and forms

| View | Controls |
| --- | --- |
| Review | Ctrl+Y approves, Ctrl+N declines, and Ctrl+R requests a reusable approval where offered. |
| Question | Up and Down move between choices. Space toggles a choice, Tab switches the answer mode, and Shift+Tab goes to the previous prompt. Enter accepts, Ctrl+J inserts a newline in text entry, and Ctrl+N skips. |
| Plan | Ctrl+Y applies the plan, Ctrl+N discards it, and R opens revision. In the revision editor use Enter to submit, Ctrl+J for a newline, and Ctrl+Z or Alt+Z to undo or redo. |
| Organization | Tab and Shift+Tab move between fields. Space toggles archive state when that field is selected, and Enter saves. |

Esc closes a detail or backs out of its form. Arrow keys, Page Up, Page Down, and the mouse wheel scroll eligible content. F3 changes focus in docked detail and plan views. To see the full shipped bindings or replace these shortcuts, use `alsvth config defaults` and edit the named keymap in Lua. [Keys and action arguments](../configuration/terminal-actions.md)
