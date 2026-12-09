# Request limits and execution

## Control concurrency and repetition

Use `execution.concurrent_turns` to set how many turns can run at once. The shipped value is four. `execution.queued_requests_per_session` caps waiting requests in one session. It defaults to 32 and accepts 1 through 128.

Use `agents.NAME.budgets` to limit work per turn.

| Key under `agents.NAME.budgets` | General default | Limit |
| --- | --- | --- |
| `steps` | 12 | Model steps, 1–64. |
| `tool_calls` | 24 | Tool calls, up to 128. |
| `wall_seconds` | 300 | Elapsed seconds, 1–3,600. |
| `output_tokens` | 2,048 | Per-call output, 128–16,384, while preserving room for input. |
| `total_tokens` | Unset | Positive combined input and output token budget across the turn. |
| `cost_usd` | Unset | Estimated US dollars across the turn. Requires matching provider pricing. |
| `model_retries` | 2 | Extra inference attempts shared across the turn, 0–5. A retry follows a rate limit, a timeout or conflict status, a server error, a refused connection, or an endpoint that stalls or disconnects before it sends any output. |
| `repeated_tool_batches` | 3 | Repetitions of an unchanged call sequence, 0–16. Zero disables this guard. |
| `tool_loop_cycle_length` | 4 | Longest sequence the repetition guard checks, 1–16 batches. |
| `parallel_workspace_reads` | 4 | Maximum concurrent independent workspace reads in a batch, 1–16. |

The shipped `code` agent uses 32 steps, 64 tool calls and 900 seconds. Custom agents can override each field. Child agents use the parent's admitted scope and the limits reserved for them.

Read receipts appear in the original call order. Reviews and effects run after earlier reads settle. When a limit stops a turn, inspect its saved receipts before continuing.

## Set a usage or cost limit

Set `budgets.total_tokens` for input plus output, and `budgets.cost_usd` for estimated dollars. The limits span retries, compaction, and the stages of a multi-step request. A cost limit needs a `providers.NAME.pricing` entry matching the exact model ID.

```lua
return {
  providers = {
    local_model = {
      kind = "openai_compatible",
      base_url = "http://127.0.0.1:11434/v1",
      model = "your-local-model",
      context_window = 16384,
      stream_usage = true,
      pricing = { ["your-local-model"] = { input = 0, output = 0 } },
    },
  },
  profiles = { general = { provider = "local_model" } },
  agents = {
    general = {
      budgets = { output_tokens = 1024, total_tokens = 20000, cost_usd = 0 },
    },
  },
}
```

Set `input`, `output`, `cache_read`, and `cache_write` prices in USD per million tokens for your deployment. Omitted cache rates use the input rate. The example applies zero rates for a local model. Alsvith reserves budget from the serialized request before sending it, then settles with the usage reported by the provider. When usage is unavailable the reservation stays charged to the turn's budget. Add `usage` to a terminal status area or use `alsvth sessions usage SESSION_ID --json`. [Model settings](models.md)

## Set up commands

`execution.process` describes this machine to the commands that `process_run` starts, and sets where they run under a policy that does not choose. [Let commands change the workspace](policies.md#let-commands-change-the-workspace)

```lua
return {
  execution = {
    process = {
      mode = "workspace",
      timeout_seconds = 600,
      path = { "~/.cargo/bin" },
      read = { "~/.cargo", "~/.rustup" },
      write = { "~/.cargo/registry" },
      env = { CARGO_TERM_COLOR = "never" },
      hide = { ".env", "secrets" },
    },
  },
}
```

| Key under `execution.process` | Default | Effect |
| --- | --- | --- |
| `mode` | `"projection"` | Where commands run under a policy without `process_mode`. `"projection"` uses a discarded copy of the permitted files. `"workspace"` uses the workspace folder itself. |
| `network` | `false` | Let workspace commands use the host network under a policy without `process_network`. |
| `timeout_seconds` | 120, from 1 to 3,600 | Stop a command that runs longer. The model receives the output so far. |
| `output_bytes` | 12,288, from 1,024 to 1,048,576 | Keep this much of each output stream. A longer stream keeps its start and its end. |
| `path` | Empty | Folders searched for a program before `/usr/local/bin`, `/usr/bin`, and `/bin`. Workspace mode only. |
| `read` | Empty | Paths outside the workspace that a workspace command can read, such as toolchains. |
| `write` | Empty | Paths outside the workspace that a workspace command can also change, such as build caches. |
| `env` | Empty | Variables set for every workspace command. |
| `pass_env` | Empty | Variables copied from the environment Alsvith started in. |
| `protect` | `{ ".git", ".alsvith" }` | Workspace paths a command can read and cannot change. |
| `hide` | Empty | Workspace paths a command cannot see. A hidden folder appears empty. |

Write `path`, `read`, and `write` entries as absolute paths or with a leading `~/`. A missing path is skipped. `protect` and `hide` take paths relative to the workspace folder. A command starts with `HOME` set to an empty temporary folder at your home path, so tools find the paths you list in their usual places.

### Keep a command running

The model can start a command that keeps running, such as a development server or a file watcher, with `process_start`. The command runs in the same sandbox as `process_run`, under the same policy, and waits for the same review. The model reads what the command printed since its last look with `process_output`, and ends it with `process_stop`. A background process stops when it ends by itself, when its time limit passes, when the model or you stop it, or when its conversation closes, its settings are reloaded, or Alsvith exits.

```lua
return {
  execution = {
    process = {
      background = { max_processes = 2, timeout_seconds = 7200 },
    },
  },
}
```

| Key under `execution.process.background` | Default | Effect |
| --- | --- | --- |
| `max_processes` | 4, from 0 to 16 | How many background processes can run at once in a conversation. `0` removes `process_start`, `process_output`, and `process_stop`. |
| `timeout_seconds` | 3,600, from 1 to 86,400 | Stop a background process that runs longer. |
| `output_bytes` | 65,536, from 4,096 to 4,194,304 | Keep this much of the latest output of each process. The model is told how much older output was dropped. |
| `start_seconds` | 2, from 0 to 30 | How long `process_start` waits for the first output before it answers. |

An approval to run a command does not approve starting it in the background. In the terminal, the `processes` status module counts the running background processes. `/processes` lists them with their latest output, and `/stop-process NUMBER` or `/stop-process all` stops them.

Keep `.git` protected unless you want commands to commit. A command that can write there can install a Git hook, and Git runs that hook outside the sandbox the next time you commit. A workspace command needs a project folder. Alsvith refuses a workspace that contains your home folder or a system folder.

## Check the work with your own commands

`execution.checks` names commands that Alsvith runs by itself. A command listed under `before_turn` runs when a turn starts, before the first request to the model. What it prints reaches the model with your prompt, and when it exits with an error, the turn is refused. A command listed under `before_tool` runs before each call of its tools and can refuse the call: when it exits with an error, the call does not run, and the model receives the command's output as the reason. A command listed under `after_tool` runs each time one of its tools completes, and the model reads its output with the tool result. A command listed under `before_finish` runs when the model gives its answer. When it exits with an error, the model receives the output and keeps working.

```lua
return {
  execution = {
    process = { mode = "workspace", path = { "~/.cargo/bin" }, read = { "~/.cargo", "~/.rustup" } },
    checks = {
      before_turn = {
        { name = "ticket", argv = { "sh", "-c", "git log -1 --format=%s" } },
      },
      before_tool = {
        { name = "guard", tools = { "process_run" }, argv = { "./scripts/allow-command" } },
      },
      after_tool = {
        { name = "format", tools = { "files_edit", "files_patch" }, argv = { "cargo", "fmt" } },
      },
      before_finish = {
        { name = "tests", argv = { "cargo", "test", "--quiet" }, timeout_seconds = 900 },
      },
      finish_attempts = 3,
    },
  },
}
```

With this configuration the model sees the last commit's subject with each prompt, `scripts/allow-command` decides whether each command the model asks for may run, every edit is formatted, and a turn that changed files ends only after the tests pass.

A `before_turn` command finds the prompt you typed in the `ALSVITH_PROMPT` variable. Its standard output follows the prompt as context from the check, read as untrusted data, and its standard error is left out. The output of all before-turn commands together is cut at 32 KiB. The transcript shows only the words you typed. When a command exits with an error or cannot start, the turn ends before any request with the command's output as the reason, and `run` exits with status 4. A prompt longer than 64 KiB is refused by every before-turn command. A profile whose policy cannot run commands refuses every turn while a before-turn command applies to it, so name the profiles a command is for with `profiles`.

A `before_tool` or `after_tool` command finds the tool's name in the `ALSVITH_TOOL` variable and the call's arguments as JSON in `ALSVITH_TOOL_ARGUMENTS`. A before-tool command runs after the call is approved, right before it takes effect, and the commands run in their listed order until one refuses. A before-tool command that cannot start refuses the call too, and so does every before-tool command when the call's arguments are longer than 64 KiB, since the command could not see what the call would do. An after-tool command for such a call runs without `ALSVITH_TOOL_ARGUMENTS`. Each command starts in the workspace folder, inside the sandbox that `execution.process` describes, and can change workspace files. These commands come from your configuration, so they start without a review under any policy. Planning turns run only the before-turn commands. Turns without a workspace and delegated agents run none of them. A delegated task counts as a change for the parent turn's finish checks.

| Key under `execution.checks` | Default | Effect |
| --- | --- | --- |
| `before_turn` | Empty | Up to 16 commands that run in order when a turn starts. What they print reaches the model with the prompt. The first that fails refuses the turn. |
| `before_tool` | Empty | Up to 16 commands that run before a call of one of their tools. The first that fails refuses the call. |
| `after_tool` | Empty | Up to 16 commands that follow a completed tool call. |
| `before_finish` | Empty | Up to 16 commands that run in order when the model answers. The first that fails sends the model back. |
| `finish_attempts` | 3, from 0 to 10 | How many times in one turn a failed finish check sends the model back to work. |

| Key in a command | Value and effect |
| --- | --- |
| `name` | Required label of up to 40 letters, digits, hyphens, or underscores. Unique within its list. |
| `argv` | Required program and arguments, without shell syntax. Use `{ "sh", "-c", "..." }` for a pipeline. |
| `tools` | Required under `before_tool` and `after_tool`. The tool names that start the command, such as `files_edit` or an MCP tool name, or `"*"` for every tool. |
| `when` | Under `before_finish`. `"changed"`, the default, applies the check to a turn in which a tool edited files, ran a command, or delegated a task. `"always"` applies it to every turn. |
| `cwd` | Optional workspace folder to start in. |
| `timeout_seconds` | Optional limit from 1 to 3,600. Unset follows `execution.process.timeout_seconds`. |
| `profiles` | Optional list of profile names. Unset applies the command to every profile. |

A turn fails when a finish check still fails after `finish_attempts` corrections, and when a finish check cannot start. The model's last reply stays in the transcript, and `run` exits with status 4. In JSON event mode the report sent to the model is a `user_steering` event whose `check` field holds the command's name. An after-tool command that cannot start adds a note to the tool result. Edits made by these commands are outside `/edits`, so restore them with your version control. Commands need the Linux sandbox. Check `alsvth doctor`.

## Customize planning and questions

Set `execution.planning.instructions` for a new plan, `revision_instructions` for a revision, and `apply_prompt` for the execution turn after approval. `execution.planning.public_fetch = true` allows the selected policy to govern public fetches during planning.

A model can open a form through `user_ask` when the active tool list and policy permit it. Set `operator_input = "deny"` in a policy to disable that interaction. Use `/questions` for a live form or `alsvth question show QUESTION_ID` from another client. Choices are sent as lists of option IDs. Free text uses a string. [Question commands](../commands/conversations.md#alsvth-question)

## Inspect a saved request

A saved request carries its model recipient, workspace, selected tool definitions, and approval rules. A worker can further restrict that selection. To admit newly enabled tools or changed MCP definitions, submit a new request.

```sh
alsvth queue show REQUEST_ID
alsvth queue tools REQUEST_ID --json
alsvth queue policy REQUEST_ID --json
```

Use `/steer MESSAGE` to add a correction at the next model boundary in an active turn. An in-flight action can finish before the correction takes effect. Use `/pause` to hold at a safe boundary and `/continue` to release the hold. Recover an interrupted request with its original scope after inspecting any unresolved effects. [Background requests](../guides/automation.md#run-a-background-request) · [Recovery](../guides/conversations.md#recover-after-interruption)

## Execution options

| Key under `execution` | Value and effect |
| --- | --- |
| `concurrent_turns` | 1–8, default 4. Set how many turns can run concurrently. |
| `queued_requests_per_session` | 1–128, default 32. Cap waiting requests in one session. |
| `process` | Where and with what commands run. [Set up commands](#set-up-commands) |
| `checks` | Commands that run after tool calls and before a turn ends. [Check the work with your own commands](#check-the-work-with-your-own-commands) |
| `planning.instructions` | Prompt for drafting a plan. |
| `planning.revision_instructions` | Prompt for revising a saved draft. |
| `planning.apply_prompt` | Prompt placed before the approved plan in its execution turn. |
| `planning.public_fetch` | Boolean, `false`. Enable eligible public fetches during planning subject to policy. |

See [the shipped defaults](defaults.md) for the planning prompts. [Request execution guide](execution.md)
