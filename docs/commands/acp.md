# Connect an editor

`alsvth acp` serves Agent Client Protocol v1 over stdin and stdout. An ACP client starts the command and chooses the workspace for each conversation. Use `alsvth setup` or `alsvth auth` in a terminal to configure the provider before connecting.

In Zed, add an entry to `agent_servers` in your settings and choose **Alsvith** when starting an external agent thread. Use the full binary path for `command` if the editor cannot find `alsvth` on its `PATH`. [Zed custom agents](https://zed.dev/docs/ai/external-agents.html#custom-agents)

```json
{
  "agent_servers": {
    "Alsvith": {
      "type": "custom",
      "command": "alsvth",
      "args": ["acp"]
    }
  }
}
```

Prompts support text, resource links, embedded resources, and inline images on connections that accept images. Links to workspace files use the same file attachment rules as `alsvth run --attach`. An editor embeds the text it already holds, such as a selection or a file with unsaved changes, and Alsvith sends that text to the model as you see it. Text from a workspace file follows the same attachment rules, so a file the workspace keeps from the model, such as one under `.ssh`, is refused. An embedded binary resource must be a picture. A turn takes up to eight files, pictures, and embedded texts together, with up to 64 KiB of text from each and 128 KiB in all. The editor receives streamed replies, tool status, and one-time approval requests under the selected [policy](../configuration/policies.md). Cancelling a prompt stops the active turn. The conversation stays in the local store and can reopen from the editor with the same session ID, workspace, and model connection.

Editors that support session discovery can list active workspace conversations and open them by ID. The list is paginated and can be filtered by working directory. Launch the agent with `--workspace DIRECTORY` to restrict discovery and reopening to that folder. [ACP session list](https://agentclientprotocol.com/protocol/v1/session-list)

Editors with a local transcript can use `session/resume` to reconnect without a history replay. Both `session/load` and `session/resume` require the conversation's original workspace. [ACP session setup](https://agentclientprotocol.com/protocol/v1/session-setup#resuming-sessions)

Editors with slash-command support can discover and run `/code-review`, `/plan`, [prompt files](../configuration/automation.md#prompt-files), and configured prompt, skill, and conversation workflow commands. Use `/code-review base main` or `/code-review commit HEAD` for committed changes. Each command uses the session's workspace and approval rules. The editor also receives the model's to-do list as native progress entries. [ACP slash commands](https://agentclientprotocol.com/protocol/v1/slash-commands) · [Git review options](conversations.md#alsvth-code-review)

When the model exposes reasoning effort choices, the editor can select **Reasoning effort**. Changes apply from the next prompt and carry over when reopening a saved session. [ACP session configuration](https://agentclientprotocol.com/protocol/v1/session-config-options)

Editors that advertise form support can answer the model's project questions during a turn. Alsvith saves the response in the conversation before the model continues. Use `alsvth auth` in the terminal to manage provider credentials. [ACP elicitation](https://agentclientprotocol.com/protocol/v1/elicitation)

Use `--workspace` to limit the process to one workspace. An editor opens that directory when it creates or loads a session. For worktrees, create the checkout with `alsvth worktrees create NAME` and open its reported directory in the editor. [Worktree commands](worktrees.md)

Configure MCP servers in Alsvith's Lua settings. Stdio server declarations from the editor must match a configured server's name, command, and environment assignments. Alsvith uses the configured connection and applies the active profile's tool and MCP policies. [MCP configuration](../configuration/mcp.md)
