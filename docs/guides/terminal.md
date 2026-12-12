# Terminal controls

Type a prompt in the composer and press Enter. Press Ctrl+J for a new line. Type `/` at the start of the draft to browse commands and aliases, and press Tab to complete the highlighted one. F1 or `/help` opens the command palette, which lists each command with its description and the key bound to it.

Type `@` and part of a file name to list matching workspace files. Tab or Enter puts the highlighted path in the draft and attaches that file to the turn. The list also holds the resources of connected MCP servers. Esc closes the list and leaves your text as typed. File suggestions and the `/attach` picker skip paths matched by workspace `.gitignore` files by default. [File discovery settings](../configuration/workspace.md#file-discovery) · [Mention a server's resources](mcp.md#mention-a-servers-resources)

In a new session, the start screen groups the composer with the active workspace, model, and approval policy. Click `/sessions` to resume a conversation, `/workspace` to select a folder, `/profile` to apply a preset, or `/tools`, `/tasks`, `/skills`, and `/mcps` to inspect what the session can use. You can also type any of those commands. Once the first turn starts, the conversation uses the full terminal width with the composer at the bottom. [Start screen settings](../configuration/presentation.md#start-screen)

## Choose a display

Open `/display`, type part of a name and press Enter. Esc leaves the current display in place. The three shipped presets serve different kinds of work.

| Command | Use it for |
| --- | --- |
| `/display workbench` | Monitor active work and the last request beside the transcript. On wide screens, open a picker in that space and use F3 to move between it and your draft. |
| `/display reading` | Read longer replies in a centered column. Hides reasoning summaries and idle shortcuts. |
| `/display trace` | Inspect numbered code, reasoning summaries, tool previews and the latest request's token, cost and timing information. |

Choose **From configuration** to return to your [saved display preferences](../configuration/terminal.md#display-presets). Switches keep your draft and conversation.

## Find your way around

| Control | Behavior with the shipped bindings |
| --- | --- |
| Tab | Cycle approval policies while composing |
| Page Up and Page Down | Scroll the transcript |
| Alt+Page Up and Alt+Page Down | Browse earlier or later transcript pages |
| Ctrl+End | Follow the latest output |
| Ctrl+F | Find a message in this conversation |
| Alt+Y | Copy the selected or most recent message |
| Right-click | Copy a message's source text or a link's URL |
| Ctrl+C | Interrupt the active turn or restore |
| Esc | Close a picker or back out of a preview |

Page Up and the mouse wheel can scroll through an answer while it streams. The hints show your position among loaded entries and the shortcut for following new output. Ctrl+Space focuses the transcript when there is no completion to accept. Use Up and Down to select an entry, Enter to toggle tool output or a reasoning summary, and Esc to return to the composer. Press Ctrl+End to follow the latest output.

Press Ctrl+F or run `/find` and type words from a message. The list shows your messages and the model's answers that contain each word, newest first. A word matches the start of a longer word, so `road` finds `roadmap`. Choose one to show the transcript up to it, step to the messages around it with Up and Down, and press Ctrl+End to return to the latest output. Set `ui.find.limit` and `ui.find.newest_first` to change the list. [Find options](../configuration/terminal.md#terminal-options)

Clipboard copying uses OSC 52 when the terminal supports it. For exact Markdown or links, copy the message or URL with the configured action. [Every shipped binding](terminal-keys.md)

## Switch what the session uses

Use `/provider`, `/model`, and `/effort` to choose inference settings. Use `/profile` to apply a preset, then use `/agents`, `/policy`, `/tools`, `/skills`, or `/mcps` to adjust its individual parts. Use `/workspace` to select the workspace and sharing scope for a conversation. Open `/context` to inspect the current selection.

After selecting a provider or model, wait for the new recipient in the status line. The composer accepts submissions again once the switch resolves and keeps an existing draft in its original conversation.

Start a parallel session from a Git checkout with `alsvth --worktree NAME`. Reuse the name with `--continue` to reopen its latest conversation. [Named worktrees](../commands/worktrees.md)

## Inspect requests and approvals

Open `/diff` to read the workspace's uncommitted changes, including files Git does not track yet, with added and removed lines colored. It compares the workspace folder with the last commit, or shows what your own command prints when `ui.diff.command` is set. [Diff options](../configuration/terminal.md#terminal-options)

Use `/code-review` for a read-only model review of staged, unstaged, and untracked files. Use `/code-review base main` to compare committed branch changes or `/code-review commit HEAD` to review one commit. Add a focus after the selector and revision, or enter `/code-review working FOCUS` for working changes. [Code review options](../commands/conversations.md#alsvth-code-review)

On wide terminals the inspector shows the active agent, recent request metrics, and work in progress. Tasks waiting for approval or an answer appear first. Click a task to open its details or pending decision. Press Ctrl+T or open `/tasks` to browse tasks from the keyboard. The task list docks when there is room. Use F3 to move between it and your draft, or Esc to close it. Use `/queue` for saved requests and `/processes` for commands running in the background and their latest output. Stop a background command with `/stop-process NUMBER`. [Keep a command running](../configuration/execution.md#keep-a-command-running)

Approvals and questions appear below the live transcript, in place of the composer. Scroll over the transcript to read earlier messages or over the prompt to inspect a long diff or question. On very short screens the prompt uses the available space. [Prompt settings](../configuration/terminal.md#terminal-options)

File edit reviews show the affected paths, changed lines, and any permission or final-newline details. Once a write is applied, its transcript entry shows a short diff. Focus the transcript and expand the entry for the full change. Copying the entry gives you the original unified patch. [Diff preview settings](../configuration/presentation.md#density-and-disclosure)

- **F2** or `/review` opens pending approvals. Check the target and effect. Ctrl+Y approves once and Ctrl+N declines.
- **F4** or `/questions` opens pending questions. Use Up and Down to move, Space to select multiple answers, Enter to advance or submit, and Shift+Tab to go back. Tab switches between choices and text when available.
- **Esc** returns to your draft without deciding. Alsvith keeps unfinished answers in memory for that pending question. Reopen it with F4 to continue. Closing Alsvith discards unfinished answers.

Use `/pause` to hold a turn at its next safe boundary and `/continue` to resume it. Use `/plan MESSAGE` to draft a plan and `/plans` to inspect the saved plan or approve execution. [Plans and background work](automation.md)

## Follow the model's to-do list

For work with several steps, the model can keep a to-do list with the `todo_update` tool. Each update appears in the transcript with one row for each step, and the status line shows the progress, such as `To-do 2/5`, until every step is done. Under the shipped policies the list needs no approval, because it changes nothing outside the conversation.

Set `ui.tools.todo_update = "collapsed"` to keep only the heading, and change the row marks under `ui.presentation.todo`. To turn the list off for a profile, set `profiles.NAME.tools = { exclude = { "todo_update" } }`. [Presentation settings](../configuration/presentation.md#user-messages-reasoning-and-feedback)

## Paste long text

A paste of more than ten lines appears in the draft as a placeholder such as `[Pasted text #1 +42 lines]`, so the draft stays readable. The model receives the full text in its place. Delete the placeholder to leave the paste out, or use `/edit` (Alt+E) to see and change the full text in your external editor. Set `ui.paste.collapse_lines` to change the threshold, or to `0` to insert every paste as it is, and `ui.paste.placeholder` to word the placeholder your way. [Terminal options](../configuration/terminal.md#terminal-options)

## Show the model a picture

Attach a PNG, JPEG, GIF or WebP file from the workspace as you would a text file, with `@` and part of its name or with `/attach`. You can also drop the file on the terminal window: when a paste holds only the paths of pictures inside the workspace, Alsvith attaches them and names them in the draft instead of inserting the paths. The transcript lists the pictures under your message, such as `Picture screenshots/error.png`.

To show a screenshot you copied, press Ctrl+V or run `/picture`. Alsvith reads the picture on the clipboard and attaches it as `pasted picture 1`, without a workspace and without saving a file. It asks `wl-paste` on Wayland, then `xclip` on X11. Set `ui.paste.picture_commands` to use another program, for example on macOS, and `ui.paste.picture_name` to name pasted pictures your way. `/clear-attachments` removes pasted pictures with the attached files. [Terminal options](../configuration/terminal.md#terminal-options)

Each picture can be up to 5 MiB, and a turn takes up to eight attachments of any kind. The model receives the picture itself along with its path. A provider usually rejects a request with pictures for a model that does not take them. Set `images = false` on that model's connection to have Alsvith refuse such a turn before sending it. Gemini takes PNG, JPEG and WebP pictures, so Alsvith refuses a GIF for a Gemini connection. [Connection settings](../configuration/models.md#providers)

Set `ui.paste.attach_extensions` to the file types a paste attaches, or to `{}` to keep every pasted path as text. [Terminal options](../configuration/terminal.md#terminal-options)

The model can also open pictures in the workspace itself with `files_read`. [Pictures from tools](tools.md#work-with-files-and-commands)

## Show the model a PDF

Attach a PDF from the workspace the same way, with `@`, `/attach`, or by dropping it on the terminal. Alsvith knows a PDF by its first bytes and sends the whole file of up to 10 MiB, so the model reads its text and pages directly. The transcript lists it under your message, such as `Document reports/q3.pdf`, and a document counts toward the eight attachments a turn takes.

Each page counts for about 8 KiB of the context window, so a long document leaves less room for the conversation. Set `documents = false` on a connection whose model does not read PDFs to have Alsvith refuse such a turn before sending it. [Connection settings](../configuration/models.md#providers)

## Run a command of your own

Start a draft with `!` to run the rest of it in your shell, as in `!git status`. `/shell COMMAND` does the same. Alsvith steps aside while the command runs, so the command has the terminal to itself and shows its output, colors and prompts as it would in your shell. Press Enter when it ends to return to the conversation. The status line then says how the command ended.

The command runs as you, with the environment Alsvith was started with, in the workspace folder or, without a workspace, the folder Alsvith started in. The sandbox and the approval policy apply to the model's tools and not to a command you type. Its output stays on your screen and is not sent to the model.

To show the model what a command printed, set `ui.shell.share = true`. The output then appears in the draft as a placeholder such as `[Output of cargo test +40 lines]`, and the next turn you send includes it with the command and how it ended. Delete the placeholder to keep the output to yourself. A shared command writes to a pipe rather than the terminal, so programs that color or page their output for a terminal may print plainly. Alsvith keeps the last 32 KiB of the output and returns two seconds after the command ends, even when a process the command started in the background still holds the output open.

Set `ui.shell.prefix` to mark commands another way, `ui.shell.command` to choose the shell, `ui.shell.pause = false` to return without waiting for Enter, and `ui.shell.enabled = false` to turn the commands off. [Terminal options](../configuration/terminal.md#terminal-options)

## Leave the terminal while a turn runs

The window title names the conversation and changes when an approval or a question is waiting. When the terminal window is in the background, Alsvith sends a desktop notification as a turn finishes or needs you. Terminals such as iTerm2, kitty, WezTerm, and Ghostty show these notifications. [Notification settings](../configuration/terminal.md#hook-and-notification-options)

## Work in a small terminal

A review needs at least 42 columns and 12 rows. Scroll the diff before approving. Markdown tables can wrap or stack on narrower screens. Use `/layout` to switch layouts, `/theme` to try color themes, and `/reload` to apply saved Lua layout, Markdown, and keybinding changes. [Customize the terminal](../configuration/terminal.md)
