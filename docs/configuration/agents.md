# Agents and profiles

An agent supplies instructions, context behavior, effort, and budgets. A profile chooses an agent or roster and combines it with a connection, policy, and selections for tools, skills, and MCP servers.

## Create a profile

```lua
return {
  agents = {
    reviewer = {
      extends = "general",
      instructions = "Review the proposal and cite the relevant file paths.",
      budgets = { steps = 5 },
    },
  },
  profiles = {
    review = {
      extends = "code",
      agent = "reviewer",
      agents = { "reviewer", "code" },
      policy = "read-only",
      tools = { default = "off", include = { "files_read", "files_search" } },
      agent_overrides = {
        code = { instructions = "Explain possible changes for the reviewer." },
      },
    },
  },
}
```

Use `/profile` to load a preset and `/agents` to choose an agent. Later tool, skill, MCP, and policy selections apply to that conversation. Reapply the profile to load its initial selections again. A profile that selects another recipient opens a new conversation.

`extends` applies within either `agents` or `profiles`. Named fields merge and lists replace inherited values. The profile's `agents` roster controls agent cycling, and `agent_overrides` applies to the named agent within that profile. Use `alsvth --profile review --agent reviewer` to choose both from the CLI.

## Agent and profile options

| Key under `agents.NAME` | Value and effect |
| --- | --- |
| `extends` | An existing agent name. Inherit its fields and override the ones supplied here. |
| `instructions` | Inline instructions for the agent context source. |
| `system_prompt_file` | Instruction file relative to the declaring Lua file, within the main configuration directory. Its text follows the inline instructions. |
| `memory` | `"manual"` by default or `"relevant"` to include matching saved notes when the memory source is active. |
| `context` | Context source, tool result, and compaction settings below. |
| `budgets` | Per-turn limits below. |
| `effort` | Optional model reasoning level. |
| `delegation` | Optional child profile and budget grant. |

| Key under `profiles.NAME` | Value and effect |
| --- | --- |
| `extends` | Existing profile to inherit. |
| `agent` | Default agent name. A new unextended profile starts with `"general"`. |
| `agents` | Ordered list of agents for profile-scoped pickers and cycling. |
| `agent_overrides` | Map from agent name to agent field overrides and optional `policy`. |
| `provider` | Optional provider connection name. |
| `policy` | Optional named approval policy to select when loading the profile. |
| `tools` | Tool selection. [Filters](tools.md#tool-filters) |
| `skills` | Profile overrides for discovery and selection. [Skills](skills.md#discover-and-group-skills) |
| `mcp` | Profile overrides for MCP server definitions and selection. [MCP servers](mcp.md#connect-an-mcp-server) |

Profiles apply a preset when loaded. You can then change the selection through the session pickers. [Create a profile](agents.md#create-a-profile)

## Delegate a task

Configure `agents.NAME.delegation.profiles` to select permitted child profiles and set `max_children`, `max_parallel_children`, and `child_budget` to bound their work. Include `agents_delegate` when the profile has an explicit tool list. A child has its own conversation and runs under the parent's authorized recipient and workspace scope.

Use `alsvth agents delegate PARENT PROFILE "Task"` to launch a child directly. Use `/tasks` to inspect child activity, or `alsvth agents activity PARENT --json` and `alsvth agents result PARENT CHILD --json` to read it from scripts. [Delegation commands](../commands/conversations.md#alsvth-agents)

## Delegation options

| Key under `agents.NAME.delegation` | Value and effect |
| --- | --- |
| `profiles` | List of 1–16 permitted child profile names. |
| `max_children` | Total child sessions per parent turn, 1–4, default 1. |
| `max_parallel_children` | Simultaneous child sessions, default `max_children`. |
| `child_budget.steps` | Child model steps, default 4. |
| `child_budget.tool_calls` | Child tool calls, default 4. |
| `child_budget.wall_seconds` | Child time allowance, default 45 seconds. |
| `child_budget.output_tokens` | Child output per model request, default 512. |
| `child_budget.model_retries` | Child retries, default 0. |
| `child_budget.total_tokens`, `child_budget.cost_usd` | Optional explicit child usage and charge shares. |

The parent reserves child shares within its own budget. Include `agents_delegate` when its profile has an explicit tool allowlist. [Delegate a task](agents.md#delegate-a-task)
