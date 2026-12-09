# Configure MCP servers

## Connect an MCP server

Supply a `command` array for a stdio server or a `url` for a Streamable HTTP server. The stdio example uses Node and the versioned filesystem server through `npx`.

```lua
return {
  mcp = {
    files = {
      command = { "npx", "-y", "@modelcontextprotocol/server-filesystem@2.4.1", "--read-only", "." },
      cwd = ".",
      tools = { default = "off", include = { "list_directory", "read_text_file" } },
    },
    library = {
      url = "http://127.0.0.1:9040/mcp",
      enabled = false,
      credential = "env:LIBRARY_TOKEN",
    },
  },
  profiles = {
    research = {
      mcp = { files = { tools = { include = { "list_directory" } } } },
    },
  },
}
```

This example enables a stdio filesystem server with two read tools. The research profile narrows that selection to directory listings. The HTTP server starts disabled and uses an environment reference for its bearer credential. [Inspect and manage servers](../guides/mcp.md#inspect-and-manage-servers)

### MCP server options

Define up to eight named servers under `mcp`. Give each server exactly one transport, either a stdio `command` or a Streamable HTTP `url`.

| Field under `mcp.SERVER` | Transport | Effect |
| --- | --- | --- |
| `command` | Stdio | List containing the executable followed by its arguments. |
| `cwd` | Stdio | Process working directory, resolved against the selected workspace or launch directory. |
| `env` | Stdio | Map of strings to set in the server process environment. |
| `env_vars` | Stdio | List of environment variable names to pass through from Alsvith's host environment. |
| `env_credentials` | Stdio | Map of process environment names to secret references. |
| `url` | HTTP | Streamable HTTP endpoint. |
| `credential` | HTTP | Secret reference used as a bearer credential. |
| `headers` | HTTP | Map of literal HTTP header values. |
| `header_credentials` | HTTP | Map of HTTP header names to secret references. |
| `enabled` | Both | Boolean, `true` by default. Start with this server enabled. |
| `tools` | Both | Server tool filter. Defaults to all eligible tools. [Tool selection](#tool-selection) |
| `resources` | Both | Boolean, `true` by default. Offer the server's resources as `@SERVER:NAME` mentions. [Resources](#resources) |
| `prompts` | Both | Filter for the server's prompts, in the form `tools` uses. Defaults to every prompt. `{ default = "off" }` offers none. [Prompts](#prompts) |
| `watch_tool_list` | Both | Boolean, `true` by default. Refresh the catalog when the server announces a tool list change. |
| `startup_timeout_sec` | Both | Connect and discover within 1–180 seconds. Default 25. |
| `tool_timeout_sec` | Both | Time allowed per tool call, 1–600 seconds. Default 30. |

Use `profiles.NAME.mcp.SERVER` to merge overrides into a server or define another one. Use `profiles.NAME.mcp = alsvith.null` to start the profile with all configured servers disabled. To switch transport, clear the inherited transport and its transport-specific settings when setting the new one.

Use `env:NAME` or `keyring:NAME` for credential references. A stdio command launches under your account. Review its executable, arguments, and directory before enabling it.

## Tool selection

Set `mcp.SERVER.tools` to select among the names advertised by that server. Use `default = "off"` with an `include` list for a narrower selection. Entries in `exclude` take precedence.

The model-facing names use `mcp__SERVER__TOOL`. Use those names in the profile's overall filter and run `alsvth tools list --all` to see the exact names. Server and tool decisions come from `policies.NAME.mcp`. [Profile tool filters](tools.md#tool-filters) · [MCP permissions](policies.md#mcp-and-reusable-approvals)

## Prompts

A server that declares prompts offers each one as the slash command `/SERVER:PROMPT`. Set `mcp.SERVER.prompts` to choose among them, with `default`, `include` and `exclude` as in the tool filter. Prompt names use letters, digits, `_`, `.` and `-`, up to 64 characters. Alsvith lists the prompts when the server connects and leaves out a prompt whose name or arguments it cannot use.

A server that offers prompts but no tools still connects. When the prompt list fails, the server's tools stay available, and `alsvth mcp show SERVER` reports why its prompts are missing. [Use a server's prompts](../guides/mcp.md#use-a-servers-prompts)

## Resources

A server that declares resources offers each one as the mention `@SERVER:NAME` in the terminal. The name comes from the resource's name, or its address when it has none, with characters other than letters, digits, `_`, `.`, `-` and `/` replaced by `-`. A second resource with the same name gets a number, as in `plan-2`. Alsvith lists up to 256 resources when the server connects, reads one when you choose it, and accepts text of up to 128 KiB.

Set `mcp.SERVER.resources = false` to leave a server's resources out, or `ui.mentions.mcp_resources = false` to leave every server's resources out of the mention list. A server that offers only resources still connects. [Mention a server's resources](../guides/mcp.md#mention-a-servers-resources)
