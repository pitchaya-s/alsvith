# Commands, workflows, and schedules

## Named commands

Use `commands.NAME` to make a prompt, skill, or sequential workflow available as `/NAME` and `alsvth invoke NAME`. Bind `command.NAME` to a key to reuse it in the terminal.

| Field | Value and effect |
| --- | --- |
| `kind` | Required. One of `"prompt"`, `"skill"`, or `"workflow"`. |
| `prompt` | Prompt text for a `"prompt"` command. |
| `skill` | Skill selector for a `"skill"` command. |
| `workflow` | Name of a sequential workflow for a `"workflow"` command. |
| `description` | Optional description shown in command discovery. |
| `aliases` | Additional names for the same invocation, empty by default. |
| `enabled` | Boolean, `true` by default. Expose the command and aliases. |

Alsvith ships one command. `/init` asks the model to read the workspace and write or update `AGENTS.md`, the [workspace guide](workspace.md#workspace-guidance) that later conversations receive. Text after the command is added to the prompt, as in `/init cover the release process`. The model writes the file with the tools and policy of the current profile, so an edit still waits for your approval when the policy asks for one.

A command of yours that sets `kind` replaces the shipped command of the same name. One that leaves `kind` out changes only the fields it names.

```lua
return {
  commands = {
    init = { enabled = false },
  },
}
```

## Sequential workflows

Set `workflows.NAME.steps` to an ordered list of 1–16 tables. Each step has a `prompt` string. Stages execute in the same conversation under the selected agent, tool list, and turn budget.

```lua
return {
  commands = {
    agenda = {
      kind = "workflow",
      workflow = "review-agenda",
      description = "Draft an agenda and review its timing",
    },
  },
  workflows = {
    ["review-agenda"] = {
      steps = {
        { prompt = "Draft a 70-minute workshop agenda." },
        { prompt = "Check that the durations sum to 70 minutes. Revise if needed." },
      },
    },
  },
}
```

## Verify a goal

Use an acceptance description and a turn limit when starting a goal. For automatic acceptance, add checks against the progress report or a deliverable. Combine checks to require every condition before accepting. Without an automatic check, use `goals complete GOAL_ID --evidence TEXT` after reviewing the result.

| Goal start option | Verification |
| --- | --- |
| `--check-report TEXT` | The model's progress contains exact-case text |
| `--check-report-exact TEXT` | The whole progress report equals the text |
| `--check-report-json FILE` | The report parses as JSON and matches the saved schema |
| `--check PATH=TEXT` | A permitted workspace file contains exact-case text |
| `--check-sha256 PATH=DIGEST` | A permitted workspace file matches the digest |
| `--check-json PATH=FILE` | A workspace JSON file matches the saved schema |

File checks require workspace read access under the goal's saved scope. Inspect the result with `goals history GOAL_ID`. Use `--max-seconds`, `--total-tokens`, and `--cost-usd` for cumulative limits. Each individual turn also uses its agent's budget. [Goal commands](../commands/automation.md#alsvth-goals)

## Connect tasks with artifacts

Each workflow task selects a `goal`, an optional worker `profile`, and optional prerequisites. Declare reusable parameters under `workflows.NAME.inputs` and reference them as `{{name}}` in objectives. A task can declare a workspace file as an output and another task can consume the accepted snapshot. The consumer's input also creates a prerequisite.

```lua
return {
  workflows = {
    handoff = {
      inputs = { topic = { type = "string" } },
      tasks = {
        draft = {
          outputs = { brief = { path = "handoff.md", type = "markdown" } },
          goal = {
            objective = "Create handoff.md on {{topic}} with the line Ready for review",
            acceptance = "Confirm the handoff has its review marker",
            checks = { { path = "handoff.md", contains = "Ready for review" } },
          },
        },
        summarize = {
          inputs = { source = { task = "draft", output = "brief" } },
          goal = {
            objective = "Summarize the attached handoff for {{topic}}",
            acceptance = "Review the summary against the handoff",
          },
        },
      },
    },
  },
}
```

Preview with `alsvth workflows plan handoff --input 'topic=Workshop'`. Start with workspace sharing and a policy that permits the required writes and reads. Use `workflows artifacts RUN_ID` to list published snapshots and `workflows artifact RUN_ID draft brief` to read the accepted bytes.

Use a task's `when` condition to compare a workflow input with a literal or read a JSON Pointer from an accepted artifact. A false condition skips the task. Use `workflows show RUN_ID` to inspect prerequisites, goal IDs, and output state. [Start and supervise a workflow](../guides/automation.md#launch-a-workflow-or-schedule)

## Task graph options

Define named tasks for supervised work. `workflows plan` resolves inputs and prerequisites before admission. Use `workflows start` to save the run and `queue serve` to supervise it.

| Key under `workflows.NAME` | Value and effect |
| --- | --- |
| `description` | Optional human-readable purpose. |
| `inputs` | Map from parameter names to declarations. A declaration has required `type` of `"string"`, `"integer"`, or `"boolean"`, optional `description`, and optional matching `default`. |
| `limits.max_seconds` | Optional cumulative elapsed time limit for the run. |
| `limits.total_tokens` | Optional cumulative input and output token limit. |
| `limits.cost_usd` | Optional cumulative estimated model charge limit. |
| `tasks` | Map of 1–64 task names to task definitions. |

| Key under `tasks.TASK` | Value and effect |
| --- | --- |
| `profile` | Worker profile name. Omit to use the primary worker. |
| `after` | List of task names that must reach acceptance first. |
| `when` | Optional condition. Use `{ input = NAME, equals = VALUE }` for a declared input or `{ artifact = { task = TASK, output = NAME }, pointer = POINTER, equals = VALUE }` for an accepted JSON artifact. |
| `inputs` | Map of artifact attachment names to `{ task = TASK, output = NAME }`. |
| `outputs` | Map of output names to `{ path = PATH, type = TYPE }`. The path is workspace-relative, and type is `"text"`, `"markdown"`, `"json"`, or `"binary"`. |
| `goal` | Required goal definition below. |

Artifact inputs and conditions add their producer as a prerequisite. Skipped tasks appear in the workflow plan or run state. Accepted text, Markdown, and JSON artifacts can enter a later task's context. Export a saved artifact with `workflows artifact RUN_ID TASK OUTPUT`.

### Goal definition

| Key under `goal` | Value and effect |
| --- | --- |
| `objective` | Required text describing the intended result. |
| `acceptance` | Required text describing how to assess the result. |
| `max_turns` | Turn allowance, 8 by default. |
| `max_seconds` | Optional elapsed-time limit including downtime. |
| `total_tokens` | Optional usage limit across the goal's turns. |
| `cost_usd` | Optional estimated US dollar limit across turns. |
| `priority` | Integer, 0 by default. Higher values run first among ready goals. |
| `attachments` | List of eligible workspace-relative text sources for goal turns. |
| `checks` | File verification tables. Each has a `path` and one of `contains` for a literal marker, `sha256` for a digest, or `schema` for a JSON Schema table. |
| `report_checks` | Report verification tables. Each uses `contains`, `equals`, or `schema`. |

Use `{{name}}` to insert a declared input into an objective. Goals with verification checks require each check to pass. Review a goal without automatic acceptance in `goals show` and record evidence with `goals complete`. [Goal checks](automation.md#verify-a-goal)

## Choose a trigger

The settings under `schedules.NAME` describe a template. Install it to save the resolved graph and worker scope. Review an updated definition with `schedules install NAME --replace`.

| Field | Value and effect |
| --- | --- |
| `workflow` | Required name of a task graph. |
| `inputs` | Map from input names to their typed values. |
| `trigger` | Required trigger definition below. |
| `missed` | `"latest"` by default, or `"skip"` for arrivals outside the grace period. Timed schedules coalesce to the latest due time with `"latest"`. |
| `grace_seconds` | Grace period in seconds, default 60. |
| `overlap` | `"skip"` by default, or `"allow"` to launch while an earlier run remains open. |
| `max_runs` | Optional positive cap on launches. |

| `trigger.kind` | Required fields | Optional fields |
| --- | --- | --- |
| `"once"` | `at`, an RFC 3339 timestamp with UTC offset | |
| `"interval"` | Positive `seconds` between runs | `start_at`, the first RFC 3339 timestamp |
| `"cron"` | `expression`, the cron expression | `timezone`, an IANA zone, default `"UTC"` |
| `"file_change"` | `path`, a workspace-relative file | `changes`, list of `"created"`, `"modified"`, `"removed"`, default all. `poll_seconds` defaults to 2 and `debounce_seconds` to 1. |
| `"event"` | `event`, a committed event name | `session`, a session ID for session or turn events. `include_event`, a Boolean attaching event metadata, default `false`. |

Event names are `supervisor_started`, `session_created`, `turn_started`, `turn_completed`, `turn_blocked`, `turn_cancelled`, `turn_failed`, and `turn_needs_reconciliation`. Event triggers are scoped to the saved worker and workspace. File triggers track content digests. Set a zero debounce to use the first observation. [Run a schedule](automation.md#choose-a-trigger)
