# Tool commands

Inspect the model's effective tool list and evaluate permissions under the selected profile, provider, workspace, and policy. Use `--profile`, `--policy`, or `--workspace` to inspect a different scope. [Global options](index.md#global-options)

## `alsvth tools`

| Command | Use |
| --- | --- |
| `alsvth tools list` | Inspect the active tool catalog. Use `--all` to include disabled entries and their blockers. |
| `alsvth tools show NAME` | Read a named tool's argument schema and its current availability. Use the exact name returned by `tools list`. |
| `alsvth tools check NAME ARGUMENTS` | Evaluate an example call without submitting it. Supply the arguments as a JSON object. |
| `alsvth tools path PATH` | Inspect workspace-relative path access for file operations such as read and replace. |

Each command accepts `--json` for machine-readable output. Inspect a named tool when choosing arguments and check the actual call when a policy depends on inputs.

```sh
alsvth --workspace . tools list --all
alsvth --workspace . tools show files_read
alsvth --workspace . tools check files_read '{"path":"README.md"}' --json
```

Use [tool filters](../configuration/tools.md#tool-filters) to change what a profile offers and [approval policies](../configuration/policies.md) to change the decision on an eligible call. [Built-in tool contracts](../guides/tool-contracts.md)
