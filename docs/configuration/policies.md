# Approval policies

Define policy names under `policies` and select them with `defaults.policy`, a profile's `policy`, or `--policy`. The terminal loads a policy with `/policy` and cycles available policies with Tab. A custom root policy table supplies the policy list and its ordering.

## Choose a shipped policy

| Policy | Typical decision |
| --- | --- |
| Ask for approval | Allow eligible reads and ask about edits, commands, and integrations |
| Approve for me | Allow eligible reads and edits and ask about other external effects |
| Full access | Allow eligible effects within the workspace, credential, and sandbox boundaries |
| Read only | Allow eligible file reads and deny file edits, process execution, and integrations |

## Effect rules

Each effect takes `"allow"`, `"ask"`, or `"deny"`. Allow admits an otherwise eligible effect, ask shows a review, and deny blocks it. The defaults below apply to a new policy.

| Key under `policies.NAME` | Default | Effect |
| --- | --- | --- |
| `label` | Policy name | Display text in the terminal. |
| `order` | Unset | Numeric sort order for menus and cycling. |
| `local_compute` | `"allow"` | Tools that change nothing outside the conversation: Lua tools and the model's to-do list. |
| `operator_input` | `"allow"` | Model questions sent to the operator. |
| `workspace_read` | `"allow"` | Reading and searching eligible workspace paths. |
| `workspace_edit` | `"ask"` | Managed edits and filesystem changes. |
| `public_fetch` | `"ask"` | Supported public web fetches and web searches. |
| `process` | `"ask"` | Contained command execution. |
| `process_mode` | Follows `execution.process.mode` | Where a command runs. `"projection"` uses a copy of the permitted files. `"workspace"` uses the workspace folder itself. |
| `process_network` | Follows `execution.process.network` | Let a workspace command use the host network. |
| `integration` | `"ask"` | MCP and other admitted integration effects. |
| `workspace_paths` | Empty | Add path-specific read and edit rules. |
| `tool_rules` | Empty | Add decisions for named tools and inputs. |
| `mcp` | Empty | Set a default and named decisions per MCP server. |
| `remember_approvals` | 3,600 seconds per eligible effect | Cap reusable approval lifetimes. |

## Let commands change the workspace

A new policy runs each command on a copy of the permitted workspace files, with programs from `/usr/bin` only. Nothing the command writes is kept. That suits inspection and is too narrow to build or test most projects.

Workspace mode runs commands in the workspace folder itself. The command still runs inside the Linux sandbox, without network access and without your home folder. To use it with every shipped policy, set the machine default.

```lua
return {
  execution = { process = { mode = "workspace" } },
}
```

Each policy still decides whether a command needs your approval, so **Ask for approval** and **Approve for me** review every command and **Read only** runs none. To choose per policy, set `process_mode` in your own policy table. A custom table replaces the shipped policies, so define each policy you want to keep.

```lua
return {
  policies = {
    inspect = { label = "Inspect", order = 1, process_mode = "projection" },
    build = {
      label = "Build and test",
      order = 2,
      workspace_edit = "allow",
      process_mode = "workspace",
    },
  },
  defaults = { policy = "inspect" },
}
```

| A workspace command can | It cannot |
| --- | --- |
| Read and change every file under the workspace folder | Change `.git` and `.alsvith`, which stay read-only |
| Read `/usr` and `/etc` | See your home folder, apart from the paths you list |
| Use a temporary home folder and `/tmp` that last for one command | Reach the network, unless `process_network = true` |

A workspace command is not limited by `workspace.exclude` or by workspace path rules, because those govern the file tools. Hide secrets from commands with `execution.process.hide`. Changes a command makes are not saved in the edit history, so use Git or a checkpoint to undo them. With `process = "ask"`, the review shows the program, its arguments, the folder, and what the command can reach.

A delegated task or a saved request keeps the narrower of its own mode and the mode it was admitted under. Add toolchains, caches, environment variables, and time limits under `execution.process`. [Command settings](execution.md#set-up-commands)

## Workspace path rules

Set `workspace_paths` to a list of rules. Each rule has a required workspace-relative glob `pattern`, plus an optional `read` decision and `edit` decision. The last matching rule for an effect wins within the list. Base effect policies and hard path boundaries still apply. Supply `{ all_of = { LIST_A, LIST_B } }` to require both rule sets. Use `alsvth tools path PATH --json` to inspect a path's effective permissions.

```lua
return {
  defaults = { policy = "project-review" },
  policies = {
    ["project-review"] = {
      workspace_paths = {
        { pattern = "notes/**", edit = "ask" },
        { pattern = "notes/private/**", read = "deny", edit = "deny" },
      },
    },
  },
}
```

## Tool and input rules

Map an exact tool name to a decision, or use a table with `default` and `rules`. The `default` is `"allow"` when omitted. Each rule contains a `decision` plus one or more matches. When several rules match, the strictest decision applies. Use `{ all_of = { MAP_A, MAP_B } }` to intersect tool rule maps.

| Rule field | Match |
| --- | --- |
| `decision` | Required `"allow"`, `"ask"`, or `"deny"`. |
| `arguments` | Map of JSON Pointer keys to exact values within the call arguments. |
| `argv_prefix` | List of exact initial arguments for a process tool. |
| `url_host` | Exact hostname for a fetch rule. |

```lua
return {
  defaults = { policy = "narrow-read" },
  policies = {
    ["narrow-read"] = {
      tool_rules = {
        files_read = {
          default = "ask",
          rules = {
            { arguments = { ["/path"] = "README.md" }, decision = "allow" },
          },
        },
      },
    },
  },
}
```

Run `alsvth tools check files_read '{"path":"README.md"}' --json` under this policy to inspect the decision and matching rule. A filter selects which tools are available. A policy governs the effect of an admitted call. [Tool filters](tools.md#tool-filters)

## MCP and reusable approvals

Under `policies.NAME.mcp.SERVER`, `default` sets a decision for the server and `tools` maps exact server tool names to decisions. Use the names advertised by that server. A specific tool decision takes precedence over the server default. An integration-wide deny blocks all its MCP tools.

Set `remember_approvals.workspace_read` and `remember_approvals.workspace_edit` in seconds. Zero disables reusable approval for that effect. A reusable approval applies to its prepared action under the same scope. Use `/grants` to inspect and revoke grants or `alsvth review approve REVIEW_ID --remember SECONDS` to record one where permitted. [Review commands](../commands/conversations.md#alsvth-review)
