# MCP

Model Context Protocol servers can make additional tools available to a conversation. Alsvith connects to a local stdio program or a Streamable HTTP endpoint.

## Connect a server

Declare a server under `mcp` in your Lua configuration. Review the executable or endpoint and use `alsvth config check` before reloading. [Server configuration](../configuration/mcp.md#connect-an-mcp-server)

## Inspect and manage servers

Open `/mcps` to see connection status and advertised tools. Space toggles a server for the conversation, and Ctrl+R reconnects it with the shipped keymap.

```sh
alsvth mcp list
alsvth mcp show SERVER --json
alsvth mcp --session SESSION_ID list
```

The last command uses the saved conversation's server selections. Tool calls follow the integration policy, including server and tool-specific rules. [MCP permissions](../configuration/policies.md#mcp-and-reusable-approvals) · [MCP commands](../commands/mcp.md)
