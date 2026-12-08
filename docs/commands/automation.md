# Automation commands

Save work for a local supervisor with `goals` or `workflows`. Use `schedules` to start a configured workflow on a timed, file, or session event. Run the supervisor with the same worker profiles, workspace, and data directory used at admission. [Automation guide](../guides/automation.md) · [Global options](index.md#global-options)

## `alsvth goals`

A goal is a saved objective with an acceptance description and a turn budget. Start a supervisor, then save a goal in another terminal.

```sh
alsvth --no-workspace queue serve
```

```sh
alsvth --no-workspace goals start "Draft a workshop title" \
  --acceptance "Confirm the title fits on the printed agenda" \
  --max-turns 2
```

### Start a goal with `alsvth goals start`

| Option for `goals start OBJECTIVE` | Use |
| --- | --- |
| `--acceptance TEXT` | Required description of what qualifies as done. |
| `--max-turns COUNT` | Maximum goal turns, default 8. |
| `--max-seconds SECONDS` | Cumulative elapsed time including pauses and downtime. |
| `--total-tokens COUNT` | Combined input and output token budget for the goal. |
| `--cost-usd AMOUNT` | Cumulative estimated model charge. Use a connection with prices for the model. |
| `--priority NUMBER` | Order ready goals by descending priority. Defaults to 0. |
| `--after GOAL_ID` | Wait for an accepted prerequisite. Repeat to require additional goals. |
| `--paused` | Save the goal on hold until you resume it. |
| `--attach PATH` | Include an eligible workspace text file in the goal's turns. Repeat to select more files. |
| `--check PATH=TEXT` | Require exact-case text in a permitted workspace file. |
| `--check-sha256 PATH=DIGEST` | Require a workspace file with the supplied SHA-256 digest. |
| `--check-json PATH=SCHEMA_FILE` | Validate a workspace JSON file against a local schema document. |
| `--check-report TEXT` | Require exact-case text in the saved model progress report. |
| `--check-report-exact TEXT` | Require the full report to equal the supplied text. |
| `--check-report-json SCHEMA_FILE` | Validate the report as JSON against a local schema document. |
| `--json` | Print the saved goal record as JSON. |

Acceptance checks can be combined. Automatic checks run in the goal's authorized scope. A goal awaiting manual verification stays open for operator evidence. [Verification rules](../configuration/automation.md#verify-a-goal)

### Inspect and control a goal

| Command | Use |
| --- | --- |
| `alsvth goals list` | Browse saved goals. Add `--ready` to see work eligible for the next turn in priority order. |
| `alsvth goals show GOAL_ID` | Read the current scope, status, and blockers. |
| `alsvth goals history GOAL_ID` | Read settled progress and verification records. |
| `alsvth goals revise GOAL_ID` | Between turns, supply `--objective TEXT`, `--acceptance TEXT`, or `--priority NUMBER` to update those fields. Replace prerequisites with repeated `--after GOAL_ID`, or remove all with `--clear-prerequisites`. |
| `alsvth goals assign GOAL_ID` | Bind a paused or blocked goal to the selected worker profile and admissible recipient. Inspect and resume it after assignment. |
| `alsvth goals pause GOAL_ID` | Hold the next turn or pause current execution at a safe boundary. |
| `alsvth goals resume GOAL_ID` | Resume the goal. Add `--max-turns COUNT` to raise its turn allowance while retaining usage. |
| `alsvth goals cancel GOAL_ID` | Cancel outstanding work and retain goal history. |
| `alsvth goals complete GOAL_ID --evidence TEXT` | Record what you verified when accepting the result. |

`list`, `show`, `history`, `revise`, and `assign` accept `--json`. Use the goal ID with `sessions watch` to follow its conversation.

## `alsvth workflows`

Configure a named task graph in Lua. Run `plan` to resolve inputs, skipped tasks, and prerequisites before admission. Run `start` to save the graph for the supervisor.

```sh
alsvth workflows templates
alsvth workflows plan handoff --input 'topic=December workshop'
alsvth workflows start handoff --input 'topic=December workshop' --paused
```

The example uses the `handoff` graph from the [configuration guide](../configuration/automation.md#connect-tasks-with-artifacts). Resume the returned run ID when the graph and worker scope are ready.

| Command | Use |
| --- | --- |
| `alsvth workflows templates` | List configured workflow templates. |
| `alsvth workflows plan NAME` | Resolve a task graph locally. Add `--mermaid` for Mermaid diagram text or `--json` for a JSON plan. |
| `alsvth workflows start NAME` | Save a run. Use `--id UUID` to retry the same launch and `--paused` to start with a workflow-wide hold. |
| `alsvth workflows list` | List saved runs. |
| `alsvth workflows show RUN_ID` | Inspect current task outcomes, worker goals, and usage. |
| `alsvth workflows history RUN_ID` | Inspect the run's launch and control history. |
| `alsvth workflows artifacts RUN_ID` | List declared outputs and their accepted digests. |
| `alsvth workflows artifact RUN_ID TASK OUTPUT` | Write one accepted artifact's saved bytes to redirected stdout. |
| `alsvth workflows pause RUN_ID` | Hold automatic execution across the run. |
| `alsvth workflows resume RUN_ID` | Release the workflow hold. |
| `alsvth workflows cancel RUN_ID` | Cancel its active and pending tasks. |
| `alsvth workflows forget RUN_ID --yes` | Confirm removal of a settled workflow record and its artifact snapshots. Task sessions are retained. |

Use `--input NAME=VALUE` with `plan` or `start` once per supplied input. `templates`, `plan`, `start`, `list`, `show`, `history`, and `artifacts` accept `--json`. To save an artifact, redirect stdout to a file you choose.

```sh
alsvth workflows artifacts RUN_ID
alsvth workflows artifact RUN_ID draft brief > accepted-handoff.md
```

## `alsvth schedules`

Install a schedule template to bind a workflow, inputs, and worker scope. Run the supervisor for that scope to process launches.

| Command | Use |
| --- | --- |
| `alsvth schedules templates` | List schedule names, triggers, and configured workflows. |
| `alsvth schedules install NAME` | Save a schedule. Use `--paused` to install it on hold or `--replace` to update an existing definition. |
| `alsvth schedules list` | List installed schedules. |
| `alsvth schedules show SCHEDULE_ID` | Inspect the saved scope, trigger state, and any blocker. |
| `alsvth schedules history SCHEDULE_ID` | Inspect launch, skip, and state history. |
| `alsvth schedules pending SCHEDULE_ID` | Inspect pending events for a schedule. |
| `alsvth schedules pause SCHEDULE_ID` | Hold future launches. |
| `alsvth schedules resume SCHEDULE_ID` | Resume an eligible schedule. |
| `alsvth schedules cancel SCHEDULE_ID` | Stop future launches and retain the saved history. |

All schedule commands accept `--json`. Use `--limit COUNT` with `list`, `history`, or `pending` to choose a page size from 1 to 1,000. The default is 50. For trigger fields and missed launch rules, see [schedule configuration](../configuration/automation.md#choose-a-trigger).
