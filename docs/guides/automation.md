# Plans, goals, and automation

## Review a plan

Use `/plan MESSAGE` to draft a plan with read-only tool limits. Open `/plans` to inspect the plan, revise its feedback, or approve execution. Following the plan still uses the session's tool policies. The CLI supports `run --plan`, `run --revise-plan PLAN_ID`, and `run --apply-plan PLAN_ID`. [Plan commands](../commands/conversations.md#alsvth-plans)

## Run a background request

In one terminal, start the local supervisor.

```sh
alsvth --no-workspace queue serve
```

In a second terminal, use the same data directory, profile, agent, recipient, and workspace selection. Submit a request and use the IDs from the returned receipt.

```sh
alsvth --no-workspace run --background --json "Draft three titles for the workshop."
alsvth queue show REQUEST_ID
alsvth sessions watch SESSION_ID --include-content
```

Use `alsvth review list SESSION_ID` to find actions awaiting approval. Inspect each one with `alsvth review show REVIEW_ID`. Use `queue pause`, `queue resume`, or `queue cancel` to control a saved request. [Follow requests from a script](scripting.md)

## Save a goal

A goal has an objective, a turn limit, and acceptance criteria. The supervisor runs it when its worker is available. Review the report and record acceptance evidence when the goal requests manual verification.

```sh
alsvth --no-workspace goals start --max-turns 2 --acceptance "Choose a title suitable for a printed agenda" "Suggest a title for the workshop."
alsvth goals show GOAL_ID
alsvth goals history GOAL_ID
alsvth goals complete GOAL_ID --evidence "The title fits the printed agenda."
```

Use `goals pause`, `goals resume`, `goals revise`, or `goals cancel` to manage saved work. A goal can depend on other accepted goals through `--after GOAL_ID`. Use `queue serve --worker PROFILE` to run work from an additional profile in the same supervisor. [Goal commands](../commands/automation.md#alsvth-goals) · [Acceptance checks](../configuration/automation.md#verify-a-goal)

Goals and schedules with a saved tool list keep using it as new built-in tools become available. The supervisor checks the saved settings and tool contracts before it continues. Older records that hold only a catalog fingerprint require an exact match. Use `goals assign` or `schedules install --replace` to approve a new binding. [Automation commands](../commands/automation.md)

## Launch a workflow or schedule

In Lua, define `workflows.NAME.tasks` as named goals with optional prerequisites, worker profiles, typed inputs, and outputs. A task can consume a recorded artifact from a prerequisite. Use `{{name}}` to insert a declared input into a goal objective.

```lua
return {
  workflows = {
    workshop = {
      inputs = { topic = { type = "string" } },
      tasks = {
        draft = {
          goal = {
            objective = "Draft an agenda for {{topic}}",
            acceptance = "Check that the agenda has three sessions",
            max_turns = 2,
          },
        },
      },
    },
  },
  schedules = {
    weekly = {
      workflow = "workshop",
      inputs = { topic = "weekly workshop" },
      trigger = { kind = "cron", expression = "30 9 * * FRI", timezone = "Asia/Singapore" },
      missed = "skip",
    },
  },
}
```

Use `alsvth workflows templates` to list available graphs. Preview the resolved graph with `alsvth workflows plan workshop --input 'topic=Field notes'`, then launch it with `workflows start`. Inspect accepted artifacts and goal IDs with `workflows show RUN_ID`. Use `alsvth schedules templates` and `alsvth schedules install weekly` to inspect and install the schedule. [Workflow and schedule settings](../configuration/automation.md) · [Automation commands](../commands/automation.md)
