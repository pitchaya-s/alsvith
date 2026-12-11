# Configure Alsvith with Lua

Place a Lua file that returns a table at `~/.alsvith/config.lua`. Start with a few overrides and use the executable to inspect the resulting settings.

## Files and precedence

1. Alsvith loads its shipped defaults and saved provider registrations.
2. Enabled plugins add their agents, commands, servers, tools, workflows and themes. [Plugins](guides/plugins.md)
3. The user file can declare `imports = { "coding.lua", "layout.lua" }`. Alsvith reads imports in order and applies the declaring file's values afterward. Paths resolve within the main configuration directory.
4. Named table fields merge by key. A later scalar or list replaces the earlier value. Use `alsvith.array({})` to clear an inherited list and `alsvith.null` to clear an optional value.
5. The CLI and terminal can select a profile, agent, policy, connection, model, or effort for an invocation. `ALSVITH_PROFILE` and `ALSVITH_MODEL` also select CLI defaults.

Lua can use local variables, functions, loops, and standard table, string, math, and UTF-8 operations to compute settings. Use array tables with consecutive indices. Alsvith bounds Lua evaluation and validates the result before applying it.

## Read the environment

Call `alsvith.env(NAME)` in the user file or its imports to read an environment variable. It returns the value, or the second argument when the variable is unset. Without a second argument an unset variable gives `nil`, so `or` can supply a computed default. A variable set to an empty string returns the empty string.

```lua
local host = alsvith.env("OLLAMA_HOST", "http://127.0.0.1:11434")

return {
  providers = {
    local_model = {
      kind = "openai_compatible",
      base_url = host .. "/v1",
      model = alsvith.env("LOCAL_MODEL") or "your-local-model",
      context_window = 16384,
    },
  },
}
```

Alsvith reads the variable when it loads the file, and `/reload` reads it again. The value becomes an ordinary setting and appears in `alsvth config show` and `config explain`. Keep API keys in a `credential = "env:NAME"` reference, which names the variable without copying its value. A project's `.alsvith/config.lua`, session tables, and Lua tools cannot call `alsvith.env`.

## Inspect a setting and reload

```sh
alsvth config defaults
alsvth config show
alsvth config explain ui.keys.global.tab
alsvth config diff
alsvth config diff ./candidate.lua --json
alsvth --config ./candidate.lua config check
```

Use `config defaults --json` to read the shipped settings as data. `config diff` compares effective values against the shipped settings or previews a candidate while preserving saved provider registrations. `config explain FIELD` identifies the value's source.

Run `alsvth config edit` to change the file in your editor and save it only when it is valid. Save a valid configuration and use `/reload` in the terminal. An invalid file leaves the last valid session settings available. Use the provider or workspace picker when you want to start a session with a different recipient or workspace.

## Workspace settings

`workspace.root` accepts a path relative to the launch directory, an absolute path, or `false` for personal mode. `workspace.share` governs automatic workspace sharing with remote providers. It is enabled by default. `workspace.exclude` removes matching paths from workspace tools and source discovery. `workspace.list_scope = "global"` changes the default list scope across workspaces. Session and task pickers can also set their scope per invocation.

Use `--trust-project` to admit restricted settings from the selected workspace's `.alsvith/config.lua`. The project can suggest an existing profile and add workspace exclusions and instruction paths. Review that file before enabling project settings.

`workspace.source_scan_limit` caps entries visited by attachment searches. The picker ranks up to 200 results. Use `workspace.edit_history.enabled` to control capture of new edits and set `max_entries` and `max_bytes` to bound retained history. `workspace.checkpoints` sets path, per-file, snapshot, and total storage limits for named checkpoints. [Permissions and data](safety.md#choose-what-the-model-receives) · [File recovery](guides/conversations.md#branch-rewind-and-restore)

## Settings by topic

| Configure | Topic |
| --- | --- |
| Startup defaults, environment, sharing, and storage | [Workspace and startup](configuration/workspace.md) |
| Providers, reasoning, memory, and compaction | [Models and context](configuration/models.md) |
| Profiles, agent instructions, and delegation | [Agents and profiles](configuration/agents.md) |
| Approval, path rules, and reusable grants | [Approval policies](configuration/policies.md) |
| Model-facing tool selection and custom Lua tools | [Tools](configuration/tools.md) |
| Search roots, skill groups, and profile overrides | [Skills](configuration/skills.md) |
| Server transports, credentials, and server tool filters | [MCP](configuration/mcp.md) |
| Budgets, planning, and concurrency | [Request execution](configuration/execution.md) |
| Toolchains for commands, and commands that check the work | [Set up commands](configuration/execution.md#set-up-commands) · [Check the work](configuration/execution.md#check-the-work-with-your-own-commands) |
| Commands, workflows, and triggers | [Automation](configuration/automation.md) |
| Layouts, hooks, and notifications | [Terminal](configuration/terminal.md) |
| Keymaps, submaps, and dispatcher arguments | [Keys and actions](configuration/terminal-actions.md) |
| Colors, components, and Markdown | [Presentation](configuration/presentation.md) |
| Provider selection and setup text | [Setup wizard](configuration/onboarding.md) |
| Print or browse the complete shipped configuration | [Shipped defaults](configuration/defaults.md) |
