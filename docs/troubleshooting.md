# Troubleshooting

Run these checks with the same configuration and data directory as the affected session.

```sh
alsvth doctor
alsvth config check
alsvth auth list
```

## Setup works but the model returns an invalid stream

Check the provider route, model ID, and inference endpoint. Use a model from the account's catalog when available. Confirm that a compatible endpoint exposes the intended Chat Completions API and returns streamed inference responses. A successful connection check and a successful inference request exercise different parts of the service. [Connect a model provider](get-started/providers.md)

## A request fails with a provider error

Alsvith retries rate limits, server errors, refused connections, and endpoints that go silent before they send output. It waits at least as long as the provider's `Retry-After` header asks, and gives up when the wait would exceed the turn's time limit. Raise `budgets.model_retries` for a busy provider and the connection's `idle_timeout_seconds` for a local model that loads slowly. A reply that stalls after it started is not retried, so send the request again. [Budgets](configuration/execution.md) · [Connections](configuration/models.md)

## A workspace tool is missing

Run `alsvth tools list --all` for the effective tool catalog and its blockers. Check the selected workspace, sharing scope, profile filters, provider tool support, and active policy. Use `alsvth tools path notes.txt --json` for a particular path, and `alsvth doctor` for host support for contained commands. [Tool inspection](guides/tools.md#inspect-tool-access)

## A command cannot build or test the project

Under the shipped policies a command runs on a copy of the workspace with programs from `/usr/bin`, and its changes are discarded. Set `execution.process.mode = "workspace"` to run commands in the workspace folder. When a workspace command reports that a program was not found, add the program's folder to `execution.process.path` and its toolchain to `execution.process.read`. When a command stops at its time limit, raise `execution.process.timeout_seconds`. A build that downloads dependencies needs `execution.process.network = true` and a writable cache under `execution.process.write`. [Let commands change the workspace](configuration/policies.md#let-commands-change-the-workspace) · [Command settings](configuration/execution.md#set-up-commands)

## The model used its output token budget

The reply reached the agent's `budgets.output_tokens` limit before it was complete. A reasoning model can spend the whole limit on thinking and return no text. Raise `output_tokens` for the agent, or select a lower reasoning effort with `/effort`. [Control concurrency and repetition](configuration/execution.md#control-concurrency-and-repetition)

## A turn fails at a finish check

A command under `execution.checks.before_finish` still exited with an error after the model's corrections, or it could not start. The outcome names the check. Read the report in the transcript, or run the command yourself in the workspace. For a check that could not start, add the program's folder to `execution.process.path`. Raise `finish_attempts` to allow more corrections. A check with `when = "always"` also applies to a turn that changed nothing. [Check the work with your own commands](configuration/execution.md#check-the-work-with-your-own-commands)

## Alsvith stops with an internal error

A crash returns the terminal to its normal state and prints the cause with the version line. Saved sessions stay in the data directory, so start Alsvith again and reopen the session. Report the printed message together with the output of `alsvth --version`. Set `RUST_BACKTRACE=1` before reproducing the problem to include the call stack.

## Reload did not apply a Lua change

Use `alsvth config check` to validate the saved file and `alsvth config explain FIELD` to see its source. `alsvth config edit` reopens a file that no longer loads and saves it once it is valid. Run `/reload` in the terminal after the current request settles. Use `/provider` or `/workspace` when the intended change switches the recipient or working directory. [Files and precedence](configuration.md#files-and-precedence)

## A review or table is hard to read

Resize a review to at least 42 columns by 12 rows, then scroll the displayed diff. Check the shortcuts shown beside the controls if a configuration changed them. Markdown tables adapt to available width, so widening the terminal can expose additional columns. [Terminal controls](guides/terminal.md) · [Presentation settings](configuration/presentation.md#style-markdown)

## Shift+Enter sends the draft

Shift+Enter inserts a line break only in a terminal that reports modified keys. Press Ctrl+J in other terminals. If stray characters appear when Alsvith starts, set `ui.enhanced_keys = false`. [Terminal options](configuration/terminal.md#terminal-options)

## Sessions fail to open or search

Run `alsvth store check` to verify the session database. It lists damaged pages, broken references, and a storage layout from another version. If you have a backup, `alsvth store restore FILE` verifies it and `--yes` replaces the damaged database after saving a copy. [Back up and restore](commands/local.md#alsvth-store)

## A request was interrupted

Run `alsvth queue show REQUEST_ID` for the queued state and `alsvth sessions pending SESSION_ID` to locate unresolved effects. Reopen the original session before recovering its request. [Recover after interruption](guides/conversations.md#recover-after-interruption)
