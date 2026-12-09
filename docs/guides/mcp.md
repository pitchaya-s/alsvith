# MCP

Model Context Protocol servers can make additional tools and prompts available to a conversation. Alsvith connects to a local stdio program or a Streamable HTTP endpoint.

## Connect a server

Declare a server under `mcp` in your Lua configuration. Review the executable or endpoint and use `alsvth config check` before reloading. [Server configuration](../configuration/mcp.md#connect-an-mcp-server)

## Use a server's prompts

A server's prompts appear among the slash commands as `/SERVER:PROMPT`. Type the prompt's arguments after it, and Alsvith sends the text the server returns as your turn.

```text
/github:review-pr 128
/docs:summarize topic=caching "for new contributors"
```

Words fill the prompt's arguments in order, and the last argument takes the rest of the line. `NAME=VALUE` sets an argument by name, and double quotes keep spaces in a value. A missing required argument shows how to call the prompt. Alsvith accepts prompts whose messages are text written for you to send, and refuses one that speaks for the assistant or carries pictures or other files. [Prompt settings](../configuration/mcp.md#prompts)

## Inspect and manage servers

Open `/mcps` to see connection status, advertised tools and prompts. Space toggles a server for the conversation, and Ctrl+R reconnects it with the shipped keymap.

```sh
alsvth mcp list
alsvth mcp show SERVER --json
alsvth mcp --session SESSION_ID list
```

The last command uses the saved conversation's server selections. Tool calls follow the integration policy, including server and tool-specific rules. [MCP permissions](../configuration/policies.md#mcp-and-reusable-approvals) · [MCP commands](../commands/mcp.md)
