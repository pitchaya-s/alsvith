# MCP

Model Context Protocol servers can make additional tools, prompts and resources available to a conversation. Alsvith connects to a local stdio program or a Streamable HTTP endpoint. Alsvith can also be an MCP server itself, so another agent can hand it a task.

## Connect a server

Declare a server under `mcp` in your Lua configuration. Review the executable or endpoint and use `alsvth config check` before reloading. [Server configuration](../configuration/mcp.md#connect-an-mcp-server)

The model receives the text of a tool's result and its structured content. Pictures in the result go to the model as pictures, and embedded resources that hold a picture or a PDF go to it as attachments, up to four in all. Audio, links, and other embedded resources are counted in the result rather than sent. [Pictures from tools](tools.md#work-with-files-and-commands)

## Find tools in a large catalog

When the available MCP schemas take up about a tenth of the model's context window, Alsvith offers `tool_search` and loads MCP contracts on demand. The model can search names and descriptions to make matching tools available on the following step. A search returns up to five matches. Recent matches stay available while they fit the tool budget, and recovered turns reuse their recorded search results.

Review `/tools` or `alsvth tools list --all` to see the full catalog. `tool_search` follows the local computation and tool selection policies, and discovered tools still use their usual MCP approvals. Disable `tool_search` for a profile or session to send the admitted schemas upfront. [Tool commands](../commands/tools.md) · [MCP permissions](../configuration/policies.md#mcp-and-reusable-approvals)

## Use a server's prompts

A server's prompts appear among the slash commands as `/SERVER:PROMPT`. Type the prompt's arguments after it, and Alsvith sends the text the server returns as your turn.

```text
/github:review-pr 128
/docs:summarize topic=caching "for new contributors"
```

Words fill the prompt's arguments in order, and the last argument takes the rest of the line. `NAME=VALUE` sets an argument by name, and double quotes keep spaces in a value. A missing required argument shows how to call the prompt. Alsvith accepts prompts whose messages are text written for you to send, and refuses one that speaks for the assistant or carries pictures or other files. [Prompt settings](../configuration/mcp.md#prompts)

## Mention a server's resources

Type `@` and part of a resource's name to list a server's resources beside workspace files, as `@SERVER:NAME` with the resource's description. Tab or Enter reads the resource, and its text joins the draft as a placeholder such as `[@docs:plan +40 lines]`. The next turn you send includes the text with the resource's address. Delete the placeholder to leave it out. A resource that is not text, or that the server cannot read, stays out of the draft, and the transcript shows why. [Resource settings](../configuration/mcp.md#resources)

## Inspect and manage servers

Open `/mcps` to see connection status, advertised tools, prompts and resources. Space toggles a server for the conversation, and Ctrl+R reconnects it with the shipped keymap.

```sh
alsvth mcp list
alsvth mcp show SERVER --json
alsvth mcp --session SESSION_ID list
```

The last command uses the saved conversation's server selections. Tool calls follow the integration policy, including server and tool-specific rules. [MCP permissions](../configuration/policies.md#mcp-and-reusable-approvals) · [MCP commands](../commands/mcp.md)

## Serve Alsvith to another agent

`alsvth mcp serve` runs Alsvith as an MCP server on standard input and output. Another agent or MCP client can then give Alsvith a task, such as a coding agent that delegates work to a model you configured for Alsvith. Register the command with the client as a stdio server, and choose the workspace and profile with the [global options](../commands/index.md#global-options):

```json
{
  "mcpServers": {
    "alsvith": {
      "command": "alsvth",
      "args": ["--workspace", "/path/to/project", "--profile", "review", "mcp", "serve"]
    }
  }
}
```

The server offers one tool, `alsvith`. Its `prompt` argument is the task, and Alsvith works on it with its own model, tools and [approval policy](../configuration/policies.md). The result holds Alsvith's answer, and its structured content adds `session_id`, `request_id` and `status`. Pass `session_id` in a later call to continue that conversation, which also appears in `/sessions`. A call that fails or ends without finishing is marked as an error and says why.

An action that the policy asks you to review appears as a form in the client, if the client supports MCP forms (elicitation), and so do questions the model asks you. Without forms, the turn stops at an action that needs review and the result reports it as blocked, so choose a policy that allows what the task needs. When a call carries a progress token, Alsvith sends a progress note at each model step and tool call. Cancelling the call stops the turn at its next safe point. A task can take minutes, so raise the client's time limit for tool calls, such as `tool_timeout_sec` when one Alsvith calls another.

The server uses the `initialize` handshake of the MCP versions from 2025-03-26 to 2025-11-25.
