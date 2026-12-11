# MCP commands

Inspect configured Model Context Protocol servers and the tools, prompts and resources they make available, or serve Alsvith itself to an MCP client. Manage server definitions and per-profile overrides in Lua. [MCP configuration](../configuration/mcp.md)

## `alsvth mcp`

| Command | Use |
| --- | --- |
| `alsvth mcp list` | Report connection status for the configured servers. |
| `alsvth mcp show NAME` | Inspect one server's destination, status, exposed tool names, prompt commands, and resource mentions. |
| `alsvth mcp serve` | Serve Alsvith as an MCP server on standard input and output, with one tool that takes a task. [Serve Alsvith to another agent](../guides/mcp.md#serve-alsvith-to-another-agent) |

`list` and `show` accept `--json` for scripting. Use `--session SESSION_ID` to inspect servers using a saved conversation's choices. Add `--profile NAME` to inspect a selected profile. [Global options](index.md#global-options)

```sh
alsvth --profile research mcp list
alsvth mcp --session SESSION_ID show SERVER_NAME --json
```

Use `/mcps` to toggle and reconnect servers in the terminal. Server-specific policy governs tool calls after discovery. [Manage servers in the terminal](../guides/mcp.md#inspect-and-manage-servers)
