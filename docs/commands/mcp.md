# MCP commands

Inspect configured Model Context Protocol servers and the tools, prompts and resources they make available. Manage server definitions and per-profile overrides in Lua. [MCP configuration](../configuration/mcp.md)

## `alsvth mcp`

| Command | Use |
| --- | --- |
| `alsvth mcp list` | Report connection status for the configured servers. |
| `alsvth mcp show NAME` | Inspect one server's destination, status, exposed tool names, prompt commands, and resource mentions. |

Both commands accept `--json` for scripting. Use `--session SESSION_ID` to inspect servers using a saved conversation's choices. Add `--profile NAME` to inspect a selected profile. [Global options](index.md#global-options)

```sh
alsvth --profile research mcp list
alsvth mcp --session SESSION_ID show SERVER_NAME --json
```

Use `/mcps` to toggle and reconnect servers in the terminal. Server-specific policy governs tool calls after discovery. [Manage servers in the terminal](../guides/mcp.md#inspect-and-manage-servers)
