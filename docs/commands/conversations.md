# Conversations and requests

Send a turn with `run`, call a Lua command with `invoke`, or control work that has already been saved. Use the recipient and workspace recorded for a session when continuing it. [Global options](index.md#global-options)

## `alsvth run`

Use `alsvth run [PROMPT]` for one turn. Quote prompts with spaces. Omit the prompt or use `-` to read stdin. Use `--resume SESSION_ID` to continue a saved conversation, or `--continue` to continue the most recent one.

```sh
alsvth --no-workspace run "Outline a 70-minute workshop"
alsvth --workspace . run --attach agenda.md "Summarize the schedule"
```

### Request options

These options apply to `run`, `invoke`, and `skills run`.

| Option | Use |
| --- | --- |
| `--resume SESSION_ID` | Continue a saved session under its recipient and workspace scope. |
| `--continue` | Continue the most recent conversation, the first one that `/sessions` lists. `workspace.list_scope` decides whether conversations from other workspaces count. |
| `--attach PATH` | Include a permitted workspace file with the turn: a text source, a PNG, JPEG, GIF or WebP picture of up to 5 MiB, or a PDF document of up to 10 MiB. Repeat to select more files, up to eight. |
| `--picture PATH` | Send a PNG, JPEG, GIF or WebP picture of up to 5 MiB from any folder, such as a screenshot, named by its file name. It needs no workspace. Repeat for more pictures. A turn takes up to eight files and pictures together. |
| `--request-id UUID` | Reuse a caller-chosen request ID when retrying the same admission. |
| `--enqueue` | Save an on-demand request. Use `queue run SESSION_ID` to start it. |
| `--background` | Save work for a supervisor started with `queue serve`. |
| `--json` | Write newline-delimited JSON events for a live turn or a receipt for a saved submission. |
| `--review` | Decide tool reviews in an attached terminal. Use this with foreground text output. |
| `--wait-for-review` | Keep a foreground request available while a separate local client answers its reviews and questions. |

Choose one delivery mode. A request saved with `--enqueue` or `--background` uses the reviewing client of its execution owner. Check the returned request and session IDs to follow the work. [Queue and supervision](#alsvth-queue)

### Plan, steer, or require structured output

| Option for `run` | Use |
| --- | --- |
| `--plan` | Draft a plan under the active planning limits and save it in the session. |
| `--revise-plan PLAN_ID` | Use the prompt as feedback on an earlier draft. |
| `--apply-plan PLAN_ID` | Approve the saved draft and submit its execution turn using its bound session. |
| `--steer RUN_ID` | Send a correction to an active turn at its next model boundary. Include `--resume SESSION_ID`. |
| `--output-schema FILE` | Require a final response that matches the JSON Schema. Plain stdout contains the validated value. With `--json`, read `run_finished.structured_output`. |

Use one planning operation per invocation. `--apply-plan` uses the saved plan as input. A revision uses the feedback prompt. Steering sends correction text without new attachments or an output schema. [Plan review](#alsvth-plans) · [Structured output](../guides/scripting.md#request-structured-output)

## `alsvth invoke`

Use `alsvth invoke NAME [ARGUMENT]` to call a configured prompt, skill, or sequential workflow command, or a [prompt file](../configuration/automation.md#prompt-files). Pass an optional text argument when the command needs one. Use the [request options](#request-options) for delivery, attachments, resumption, and review. [Named commands](../configuration/automation.md#named-commands)

## `alsvth compact`

Use `alsvth compact SESSION_ID` to save a compacted context checkpoint for a settled session using the selected model and agent settings. The transcript stays available. [Context and compaction](../configuration/models.md#context-and-compaction)

## `alsvth sessions`

### Find and inspect

| Command | Use |
| --- | --- |
| `alsvth sessions list` | List sessions in the current scope. Use `--limit COUNT` to change the default of 100 records. |
| `alsvth sessions search QUERY` | Find sessions matching a text query. Add `--messages` to see individual matching messages. |
| `alsvth sessions details SESSION_ID` | Inspect title, folder, tags, and archive state. |
| `alsvth sessions show SESSION_ID` | Read the selected conversation history. |
| `alsvth sessions preset SESSION_ID` | Inspect the saved profile, recipient, workspace, and manual selections. |
| `alsvth sessions usage SESSION_ID` | Review usage, estimated charge, and outstanding reservations. |

For `list` and `search`, add `--all` to include every workspace, `--archive active|archived|all` to choose visibility, `--folder FOLDER` to include that folder and its descendants, or `--tag TAG` to require a tag. Repeat `--tag` to require every supplied tag. The default archive filter is `active`. Use `--json` with `list`, `search`, `details`, `preset`, or `usage`.

### Organize and delete

| Command | Use |
| --- | --- |
| `alsvth sessions rename SESSION_ID TITLE` | Set a title. Use `--clear` in place of TITLE to restore the automatic title. |
| `alsvth sessions move SESSION_ID FOLDER` | Move the session to a virtual folder. Use `--clear` in place of FOLDER to return it to the root. |
| `alsvth sessions tag SESSION_ID TAG ...` | Add one or more tags. |
| `alsvth sessions untag SESSION_ID TAG ...` | Remove the named tags. |
| `alsvth sessions archive SESSION_ID` | Move the session out of the active list while retaining its history. |
| `alsvth sessions unarchive SESSION_ID` | Return a session to the active list. |
| `alsvth sessions delete SESSION_ID --yes` | Confirm permanent removal of the saved session. |

### Branch or select an earlier view

| Command | Use |
| --- | --- |
| `alsvth sessions turns SESSION_ID` | Find settled user turns and their event sequences. |
| `alsvth sessions branch SESSION_ID` | Create a new session through the latest settled turn. |
| `alsvth sessions tree SESSION_ID` | Find related branch IDs. |
| `alsvth sessions history SESSION_ID` | List preserved conversation views. Use `--limit COUNT` to change the default of 100. |
| `alsvth sessions revise SESSION_ID` | Preview switching the active history of this session. Supply `--before SEQUENCE` or `--view VIEW_ID`. |

For `branch`, use `--before SEQUENCE` to stop before a user message, or `--through SEQUENCE` to include a settled turn by its terminal event sequence. Use `turns` to find those boundaries. For `revise`, use a boundary from `turns` or a saved view ID from `history`. Read the preview and repeat the command with its `--approve CONFIRMATION` token to switch views. `turns`, `tree`, `history`, and `revise` accept `--json`. [Conversation recovery guide](../guides/conversations.md#branch-rewind-and-restore)

### Export, import, and watch

| Command | Use |
| --- | --- |
| `alsvth sessions export SESSION_ID` | Print committed events as newline-delimited JSON. |
| `alsvth sessions import FILE` | Open a portable bundle under the currently selected settings and return a new session ID. Use `-` to read a bundle from stdin, or `--json` for the import receipt. |
| `alsvth sessions watch SESSION_ID` | Replay committed events and follow new events as they arrive. |

Both event exports and watchers accept `--include-content` to include available transcript, tool, and review content. Use `--after SEQUENCE` to begin after a particular event. It defaults to 0. For `export`, use `--limit COUNT` to bound the event count. For `watch`, use `--until-run RUN_ID` to stop after that turn's terminal event and `--poll-ms MILLISECONDS` to set the idle wait (25–2,000, default 100).

To transfer a session, select `--bundle` in place of event range and content options. A bundle includes the settled history and organization. Use `-o FILE` or `--output FILE` with `--bundle` to create a new file. Review the bundle's contents before sharing it.

```sh
alsvth sessions export SESSION_ID --bundle --output workshop.json
alsvth sessions import workshop.json
```

### Reconcile and restore workspace changes

| Command | Use |
| --- | --- |
| `alsvth sessions pending SESSION_ID` | List effects whose outcomes need inspection before recovery. |
| `alsvth sessions acknowledge SESSION_ID EFFECT_ID` | Record that you inspected an uncertain effect. |
| `alsvth sessions edits SESSION_ID` | List captured edits. Use `--limit COUNT` to change the default of 50. |
| `alsvth sessions restore SESSION_ID EDIT_ID` | Preview undoing the changes from a single managed edit. |
| `alsvth sessions rewind SESSION_ID --before SEQUENCE` | Preview undoing captured changes from a settled user turn onward. Add `--conversation` for a combined file and history rewind. |
| `alsvth sessions redo SESSION_ID` | Preview restoring the latest saved rewind, including its history view when applicable. |

`pending`, `edits`, `restore`, `rewind`, and `redo` accept `--json`. With `restore`, `rewind`, or `redo`, read the proposed changes first. Reuse the command and flags from the preview with its `--approve CONFIRMATION` token to apply them.

## `alsvth checkpoints`

A checkpoint captures eligible files in the selected workspace. Use the same workspace to list or restore it.

| Command | Use |
| --- | --- |
| `alsvth checkpoints save NAME` | Save a named snapshot of eligible workspace files. |
| `alsvth checkpoints list` | List saved checkpoints. Use `--limit COUNT` to change the default of 100. |
| `alsvth checkpoints restore CHECKPOINT_ID` | Preview the changes. Add `--prune` to include eligible extra files in the removal plan. Add `--approve CONFIRMATION` after reviewing that exact preview. |
| `alsvth checkpoints pending` | Inspect an interrupted checkpoint restore. |
| `alsvth checkpoints abandon OPERATION_ID` | End a pending restore and keep its pre-write checkpoint. |
| `alsvth checkpoints delete CHECKPOINT_ID --yes` | Confirm deletion of the saved snapshot. |

`save`, `list`, `restore`, and `pending` accept `--json`. [Checkpoint settings](../configuration/workspace.md#workspace)

## `alsvth queue`

| Command | Use |
| --- | --- |
| `alsvth queue serve` | Supervise background requests, goals, workflows, and schedules for the selected scope. |
| `alsvth queue run SESSION_ID` | Execute the oldest pending request for that session using its admitted scope. |
| `alsvth queue recover REQUEST_ID` | Continue an interrupted request from its committed checkpoint after reconciling any uncertain effects. |
| `alsvth queue list SESSION_ID` | List recent and pending requests for the session. |
| `alsvth queue show REQUEST_ID` | Inspect a request and its current outcome. |
| `alsvth queue policy REQUEST_ID` | Inspect the approval rules recorded at admission. |
| `alsvth queue tools REQUEST_ID` | Inspect the tool selection recorded at admission. |
| `alsvth queue cancel REQUEST_ID` | Withdraw a waiting request or cancel a running one. |
| `alsvth queue pause REQUEST_ID` | Hold an active request at its next execution boundary. |
| `alsvth queue resume REQUEST_ID` | Release the hold while its owner is still running. |

Use `serve --worker PROFILE` once per extra worker profile. Add `--listen` for the private Unix `control.sock` inside the data directory. The primary invocation and each worker use the configured provider and policy for their scope. [Background workflow](../guides/automation.md#run-a-background-request)

`run` and `recover` accept `--json` for events, `--review` for attached terminal review, or `--wait-for-review` for a separate reviewing client. The inspection and control commands also accept `--json` for records and receipts.

## `alsvth review`

| Command | Use |
| --- | --- |
| `alsvth review list SESSION_ID` | Find pending review IDs in a conversation. |
| `alsvth review show REVIEW_ID` | Read the exact proposed effect and its approval options. |
| `alsvth review approve REVIEW_ID` | Approve this proposal. Use `--remember SECONDS` to request reuse for eligible actions within the policy cap. |
| `alsvth review decline REVIEW_ID` | Decline the proposal. |
| `alsvth review grants SESSION_ID` | Inspect remembered approvals and their status. |
| `alsvth review revoke GRANT_ID` | Remove a reusable approval for future actions. |

Use `--request-only` with `--remember` to constrain a grant to the originating request and its recovery. `list`, `show`, `grants`, and `revoke` accept `--json`. [Reusable approvals](../configuration/policies.md#mcp-and-reusable-approvals)

## `alsvth question`

| Command | Use |
| --- | --- |
| `alsvth question list SESSION_ID` | Find pending questions in the conversation and its direct children. |
| `alsvth question show QUESTION_ID` | Read the exact form and option IDs. |
| `alsvth question answer QUESTION_ID` | Submit answers as a JSON object keyed by prompt ID. |
| `alsvth question skip QUESTION_ID` | Let the model continue after a skip. |

`list` and `show` accept `--json`. `answer` reads stdin by default. Use `--from FILE` to read an answers file or `--from -` for stdin. Use an array of option IDs for a choice prompt and a string for free text.

## `alsvth plans`

| Command | Use |
| --- | --- |
| `alsvth plans list SESSION_ID` | List drafts and their status for the conversation. |
| `alsvth plans show PLAN_ID` | Inspect a saved plan and any linked execution request. |
| `alsvth plans discard PLAN_ID` | Close a draft to future execution and retain its history. |

All three accept `--json`. Draft with `run --plan`, revise with `run --revise-plan`, and approve execution with `run --apply-plan`. [Plan options](#plan-steer-or-require-structured-output)

## `alsvth code-review`

Ask the model for prioritized findings with file and line references. Select a shared Git workspace with automatic reads allowed. A review has read-only workspace tools and uses the path limits of the selected session. Use `--share-workspace` when a remote provider needs permission to receive eligible workspace content.

```sh
alsvth code-review
alsvth code-review --base main --focus 'Check behavior at the retry boundary.'
alsvth code-review --commit HEAD
```

The default includes staged changes, unstaged changes, and untracked files that Git allows. `--base` compares committed `HEAD` with its merge base with the selected revision. `--commit` compares the selected commit with its first parent and includes the initial files for a root commit. When the workspace is a subdirectory, the review includes changes under that folder. The review reports partial coverage when path rules or size limits withhold entries or reduce them to summaries.

Use `--json` for events or `--output-schema PATH` for a final response validated against your schema. Use `--enqueue` to save a review for later, or `--background` to run it on a queue supervisor. The patch is collected when the review starts. Recovery uses the recorded patch once inference has started. [Queue commands](#alsvth-queue)

## `alsvth agents`

| Command | Use |
| --- | --- |
| `alsvth agents delegate PARENT_ID PROFILE PROMPT` | Run a child task using a profile allowed by the parent's delegation grant. |
| `alsvth agents list PARENT_ID` | List saved child sessions for a parent. |
| `alsvth agents activity PARENT_ID` | Show current activity and review state for the parent and its direct children. |
| `alsvth agents result PARENT_ID CHILD_ID` | Read the saved result of a delegated child. |

For `delegate`, use `--resume CHILD_ID` to continue an existing child, `--request-id UUID` to reuse a request ID, or `--attach PATH` to include an eligible file from the child's workspace. Use `--review` for attached terminal review, `--wait-for-review` for a separate client, or `--json` for event output. The inspection commands accept `--json` for saved records. For an isolated child, `list` shows the checkout name and path, and `result --json` includes the same checkout details. [Configure delegation](../configuration/agents.md#delegate-a-task)
