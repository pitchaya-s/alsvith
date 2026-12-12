# Permissions and data

## Choose what the model receives

Alsvith uses the launch folder as its default workspace and enables eligible workspace sharing by default. The selected provider can receive your prompt, explicit attachments, and eligible content from approved context sources and tool calls. Check `/context` to see the actual scope.

| Desired scope | Control |
| --- | --- |
| Personal chat | `--no-workspace` |
| Share items you select explicitly with a remote provider | `--no-share-workspace` |
| Let the selected provider receive eligible workspace content | `--share-workspace` |
| Use a specific folder | `--workspace DIRECTORY` |
| Also let the read tools read a folder beside the workspace, without changing it | `--add-dir DIR` |
| Admit the restricted settings in a project's `.alsvith/config.lua` | `--trust-project` |

A saved request carries its recipient and workspace scope. Review the selected connection before adding an attachment or granting an action. [Workspace and Lua settings](configuration.md#workspace-settings)

## Review effects

**Ask for approval** is the shipped default policy. Reads allowed by that policy can happen during an ordinary request. Inspect the actual path, tool arguments, and preview before approving changes. File publication checks the reviewed versions again. Use **Read only** for inspection, or choose a policy in `/policy`. [Approval policies](configuration/policies.md#choose-a-shipped-policy)

Contained commands use the host's Linux sandbox when available. Check `alsvth doctor` before relying on contained execution. Under the shipped policies a command works on a copy of the permitted files and its changes are discarded. Workspace mode lets a command read and change the whole workspace folder, including paths that `workspace.exclude` withholds from the file tools. Its output goes to the selected provider, so list secrets under `execution.process.hide`. Commands under `execution.checks` run in the same sandbox without a review, because you wrote them. [Tools](guides/tools.md) · [Let commands change the workspace](configuration/policies.md#let-commands-change-the-workspace)

Language servers under `language_servers` run in the same sandbox by default. They read the workspace, change only the folders you list under `writable`, and have no network. [Look up code with language servers](configuration/tools.md#look-up-code-with-language-servers)

MCP can start a configured local program with your operating-system authority or contact a remote server. Review its command and destination, then enable the tools you intend to use. [MCP](guides/mcp.md)

## Credentials and conversations

Use the supported keyring, provider account flow, or environment references for API keys. A Lua credential value such as `env:PROVIDER_API_KEY` refers to a secret by name. Saved account metadata belongs to the selected data directory. [Provider setup](get-started/providers.md)

Conversations, tool receipts, and saved file edits live in the selected data directory. A portable bundle can contain prompts, file excerpts, and tool results. Review a bundle before sharing it. Use `alsvth sessions export SESSION_ID` for metadata and add `--include-content` when you need recorded content. Provider-managed copies follow the provider's retention policy. To keep a copy of every session, run `alsvth store backup FILE`. The file is private to your user and holds the same recorded content as the database. [Export and import](guides/conversations.md#export-and-import) · [Back up and restore](commands/local.md#alsvth-store)

If a tool or restore stopped before its outcome was recorded, inspect the pending entry before resuming. [Recover after interruption](guides/conversations.md#recover-after-interruption)
