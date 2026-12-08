# Script the CLI

`alsvth run` accepts a prompt argument or stdin. Without `--json`, text goes to stdout and diagnostics go to stderr. With `--json`, stdout carries newline-delimited JSON. Keep stderr separate when decoding the stream.

```bash
set -o pipefail
alsvth --no-workspace run --json "Draft a title for the workshop" | jq -j 'select(.event == "text_delta") | .text'
```

Inspect the `event` discriminator and associated request fields. Use `text_delta` for streamed display, `tool_finished` for tool receipts, and `run_finished` for the terminal outcome. Check the exit status as well as the final event. [Event types](../../crates/alsvith-core/src/journal.rs)

## Request structured output

Save a JSON Schema in `schema.json` and pass it with the prompt. Alsvith validates the schema and the final response. The model can still use tools before it answers. [Choose how a schema reaches the model](../configuration/models.md#choose-how-a-schema-reaches-the-model) In JSON event mode the validated value is in `run_finished.structured_output`.

```sh
alsvth --no-workspace run --output-schema schema.json "Extract the workshop title and seat count."
```

Plain stdout for this mode carries the validated value. Use `--request-id UUID` to make retries refer to an already admitted request. Background and queued invocations print receipt IDs. Check their outcomes with `alsvth queue show REQUEST_ID`.

## Watch a session and decide a review

```sh
alsvth sessions watch SESSION_ID --after SEQUENCE
alsvth review list SESSION_ID --json
alsvth review show REVIEW_ID
alsvth review approve REVIEW_ID
```

Use `--include-content` to receive saved transcript or tool content and `--until-run RUN_ID` to stop a watcher after a turn. Use `review decline` when an action should be refused. Start `run --wait-for-review` when another local client will answer the run's reviews or questions. For a directly attached terminal, use `run --review`.

On Unix, `queue serve --listen` opens a private `control.sock` in the supervisor's data directory. Pass `--socket PATH` to control that supervisor from a local script. Its configured profile, connection, and workspace constrain submissions. [CLI reference](../commands/index.md)
