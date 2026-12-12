# Architecture

Alsvith is a Cargo workspace of four crates. Each crate depends only on the ones below it.

```
alsvith            the alsvth executable: command line, terminal interface, setup wizard
  └─ alsvith-local     configuration, model connections, tools, workspace access, storage
       ├─ alsvith-core      the turn loop and the traits it runs against
       └─ alsvith-protocol  messages between a client and a running supervisor
```

## alsvith-core

The core decides what happens in a turn and performs no input or output itself. It reads no files, opens no sockets, and knows no provider.

- `runtime` holds `Run`, the loop that asks the model for a reply, prepares each tool call, waits for approval, runs the call, and records the result. It also holds budgets, retry timing, context compaction policy, and recovery of an interrupted turn.
- `model`, `tools`, `journal`, and `approval` define the traits the loop runs against: `Model`, `Tools` and `Action`, `Journal`, and `Reviewer`.
- `goal`, `question`, and `spending` hold the data types and arithmetic for goals, questions to the user, and cost.

Every step of a turn is an `Event` appended to the journal before the loop moves on. Recovery replays those events, so a turn that stops halfway resumes from the last recorded step without repeating a completed tool call.

## alsvith-protocol

Serializable `Command` and `Reply` types for the private Unix socket between `alsvth` and a supervisor, with the size limits and the frame timeout both ends follow. It contains no behavior.

## alsvith-local

The local crate implements the core's traits for one machine.

| Module | Responsibility |
| --- | --- |
| `config` | Evaluate the Lua configuration in a bounded interpreter, deserialize it into `Settings`, and validate it. The shipped defaults are Lua files embedded in the executable. |
| `provider` | `HttpModel`, the `Model` implementation. `provider::wire` builds requests and decodes streams for each of the four wire protocols. |
| `accounts`, `credentials` | Sign-in flows, and secrets read from the environment or the system keyring. Configuration holds references to secrets and never their values. |
| `workspace` | Every read and write of a project file. Paths resolve beneath an open handle to the workspace folder, and links, excluded paths, and credential files are refused. An edit replaces its file by rename and keeps a backup until the replacement is recorded. |
| `tools` | `Toolbox`, the `Tools` implementation: file tools, web fetch, questions, Lua tools, and commands that run without a shell inside a Bubblewrap sandbox. `tools::checks` runs the user's commands after a tool and before a turn ends. |
| `mcp` | A client for MCP servers over HTTP and stdio. |
| `store` | The SQLite database: the journal, sessions, the request queue, edits, goals, workflows, schedules, memory, search, and maintenance. `schema.sql` is the schema. |
| `engine` | Assemble a turn from a profile: model, tools, MCP servers, child agents, and limits. `engine::turn` builds the `Run` and executes it. |
| `service`, `gateway`, `supervisor` | Serve the control socket, and claim, run, and recover queued requests in the background. |

## alsvith

The executable. `main.rs` defines the command line and dispatches each command to `cli`. `tui` is the terminal interface, split into `state` (what is shown), `controller` (what a key or an event changes), and `view` (how it is drawn). `setup` and `auth` hold the first-launch wizard and the sign-in commands.

### Extending the terminal

- Define bundled preferences in `alsvith-local/defaults/terminal.lua` or `presentation.lua`. The matching types, template scopes and checks live under `alsvith-local/src/config`. A display preset applies a bounded set of visual overrides to the base UI. `tui/state/display.rs` resolves it when a session opens, switches displays or replaces its engine. Use the session's resolved `ui` for rendering, measurement and panel placement.
- For an indicator, add a module to `config::STATUS_MODULES` and supply its value in `tui/controller/painting.rs`. For a value reusable across layouts, add a chrome token in `config/presentation/template.rs` and map it in `view/composition.rs`. Expose the data through `SessionInfo`. Named components can then use it in a header, inspector, custom grid or status group.
- For a new picker, register the action in `config/ui.rs` and its argument types in `config/actions.rs`. Add the picker context, kind and selection, then route opening through `controller/actions.rs`, populate choices in `controller/discovery.rs`, and handle selection in `controller/input.rs`. Reuse picker key lookup for hints. Permission decisions remain in the dedicated review flow.
- `tui/stream.rs` puts provisional fragments and journal events on the controller's ordered update queue. A preview batch holds bounded text, reasoning, and the latest tool progress for one model step. A journal event closes the batch. Rendering can coalesce these updates without losing the order of step boundaries, and caches live transcript rows at the current width.
- Popups use the same picker state, renderer, and bindings as the fullscreen and inspector placements. The backdrop is drawn with conversation input unfocused. The popup exposes its own cursor and excludes the conversation's hit targets while it owns focus.
- The activity inspector paints opening targets for the task rows that fit. The controller opens the selected task by its request and session IDs through the same detail, review, and question routes as the keyboard picker.
- File edit reviews and transcript entries share the diff renderer. The transcript pairs each successful workspace receipt with its recorded execution intent by effect ID. Archive and reload reads use the workspace intent index to retrieve previews outside the visible event window. The recorded patch also supplies clipboard text.
- Map events to entries in `state/transcript.rs`. Render them with semantic styles from `view/palette.rs` and preserve link regions when indenting. Include new formatting inputs in `TranscriptContent`'s cache key. Scrolling and painting use the same row measurements. A paused live reply uses a temporary transcript entry until settlement or follow. It never writes to the journal.
- For approval and question prompts, `controller/painting.rs` resolves placement before loading completes. `view/panel.rs` draws the live transcript and passes the remaining rows to the same review or question renderer used in fullscreen mode. Only transcript scrolling crosses the focus boundary. The controller checks the painted target before accepting a decision.
- Cover new geometry in `view/tests.rs` and interactive behavior in `tests/terminal`. [Display presets](docs/configuration/terminal.md#display-presets) and [presentation components](docs/configuration/presentation.md) show how users can extend the shipped interface from Lua.

## Rules the code keeps

- `unsafe` is forbidden in every crate.
- Configuration types reject unknown fields, so a misspelled setting is an error.
- A tool call becomes an `Action` with a `Plan` before it runs. The plan is what the user approves.
- Files are reached only through `Workspace`, and commands only through the sandbox in `tools::process`.
- An item is `pub` only when it is part of its crate's interface. The `unreachable_pub` lint keeps this true.

## Tests

- Unit tests sit beside the code they test, in a `tests` module or a `tests.rs` file.
- `crates/*/tests` holds integration tests. Those under `crates/alsvith/tests/cli` run the compiled executable against local HTTP fixtures that stand in for a model provider.
- `crates/alsvith/tests/product_pty.py` and `edit_fault_pty.py` drive the executable in a pseudo-terminal. Each scenario lives in `crates/alsvith/tests/terminal`.

[Contributing](CONTRIBUTING.md) lists the commands that run each set.
