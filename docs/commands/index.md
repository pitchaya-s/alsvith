# Command line

Run `alsvth` by itself to open the terminal interface. Use a subcommand for a single request, inspection, or automation task. Start with `alsvth run "Summarize my notes"` for a synchronous turn, or send a prompt on stdin.

```sh
printf '%s\n' "Suggest three titles for a workshop agenda." |
  alsvth --no-workspace run -
```

Open the interface on a saved conversation with these options. They apply when no subcommand follows.

| Option | Effect |
| --- | --- |
| `-c`, `--continue` | Reopen the most recent conversation in the terminal interface. It is the first entry that `/sessions` lists, so `workspace.list_scope` decides whether other workspaces count. Use `run --continue` to send that conversation one prompt from a script. |
| `-r`, `--resume` | Open the session list to choose a conversation. |
| `-r SESSION_ID`, `--resume SESSION_ID` | Reopen that conversation. |

## Find a command

| To do this | Start here |
| --- | --- |
| Send a prompt, resume a session, or inspect its files and history | [Conversations and requests](conversations.md) |
| Ask the model to review Git changes | [Code review](conversations.md#alsvth-code-review) |
| Use Alsvith from an ACP editor | [Connect an editor](acp.md) |
| Connect an account, validate Lua, or inspect a setting | [Setup and configuration](configuration.md) |
| Inspect a tool, its input contract, or a proposed call | [Tool commands](tools.md) |
| Install, browse, or invoke a skill | [Skill commands](skills.md) |
| Inspect MCP servers, or serve Alsvith to an MCP client | [MCP commands](mcp.md) |
| Install, update, or remove a plugin | [Plugin commands](plugins.md) |
| Save a goal, launch a workflow, or install a schedule | [Automation](automation.md) |
| Run a session in a separate Git checkout | [Worktrees](worktrees.md) |
| Manage notes, back up every session, set up completions, or inspect the host | [Local data and diagnostics](local.md) |

Use `alsvth --help` for the commands in your installed executable and `alsvth sessions export --help` for one command. The `help` subcommand also accepts a path such as `alsvth help sessions export`.

## Global options

Place a global option before or after the subcommand. Use the same configuration, data directory, and recipient when resuming a saved request.

| Option | Effect |
| --- | --- |
| `--config FILE` | Read an alternate Lua file. Defaults to `~/.alsvith/config.lua`. |
| `--data-dir DIRECTORY` | Select a local session and account store. On Linux the default is `$XDG_DATA_HOME/alsvith` or `~/.local/share/alsvith`. |
| `--profile NAME` | Load a named profile. This overrides `ALSVITH_PROFILE` and the configured startup profile. |
| `--agent NAME` | Use a named agent with the selected profile, including its overrides for that agent. |
| `--policy NAME` | Choose an approval policy for this invocation. |
| `--connection NAME` | Select an exact configured provider connection. |
| `--model ID` | Select an exact model ID on the connection. This overrides `ALSVITH_MODEL` and the connection default. |
| `--effort LEVEL` | Select an available reasoning level or `default` to leave it to the provider. |
| `--workspace DIRECTORY` | Select the folder used by workspace tools, sources, and scoped listings. The shipped default is the launch folder. |
| `--add-dir DIR` | Let the file tools also read this folder beside the workspace, without changing it. Repeat for more folders. [Added folders](../configuration/workspace.md#added-folders) |
| `--worktree NAME` | Create or reopen a named Git worktree for this run. Use `--workspace` to select its source checkout. [Worktrees](worktrees.md) |
| `--no-workspace` | Start in personal mode. This is an alternative to selecting or trusting a workspace. |
| `--share-workspace` | Allow the remote provider to receive eligible automatic workspace context and tool results. |
| `--no-share-workspace` | Withhold automatic workspace access from remote models. Explicit attachments remain selectable. |
| `--trust-project` | Admit restricted settings from the selected folder's `.alsvith/config.lua` for this invocation. |
| `--ask-key` | Read an API key for this invocation from a hidden terminal prompt. |
| `--enable-skill-group @GROUP` | Enable the named skill group. Repeat for additional groups. |
| `--disable-skill-group @GROUP` | Withhold the named skill group. Repeat for additional groups. |
| `--socket PATH` | Use a running supervisor's private Unix control socket and its configured scope. |
| `-h`, `--help` | Show the current command's help and accepted arguments. |

The socket supports `doctor`, `run --background`, `code-review --background`, `queue show`, `queue cancel`, `queue pause`, `queue resume`, `sessions watch`, `review`, `question`, `plans`, and `agents activity`. Keep provider, workspace, and store options on the supervisor invocation when using the socket. [Script the CLI](../guides/scripting.md)

## Read results in a script

Foreground turns write their reply to stdout. Use `run --json` for newline-delimited JSON events. A queued submission can return a receipt before any model output exists. Use its request ID with `queue show` to inspect the result. Commands that list or inspect records describe their own `--json` output. [Request options](conversations.md#request-options)

| Exit code | Meaning for requests |
| --- | --- |
| `0` | Completed successfully, or accepted by the queue when using asynchronous delivery. |
| `2` | An argument, configuration, or other command-level error stopped the invocation. |
| `3` | The request is blocked. Inspect its state and address the blocker. |
| `4` | Execution failed, was interrupted, or has an unresolved effect. |
| `5` | A foreground invocation returned a queued or running receipt. |
| `130` | The request was cancelled. |

For background delivery, check the receipt's state to distinguish admission from completion.
