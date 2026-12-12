# Tools

Tools let a model inspect workspace files, propose edits, run contained commands, and request other actions under the active policy.

## Inspect tool access

Open `/tools` to browse the tools available to the current conversation. Press Enter to inspect a tool and Space to toggle it between requests. The selected model, workspace, profile, and policy all affect admission.

```sh
alsvth tools list --all
alsvth tools show files_replace
alsvth tools check files_read '{"path":"README.md"}'
alsvth tools path README.md --json
```

The full catalog shows why a tool is unavailable. Use the tool schema to inspect its arguments and the active policy to see when it asks for a decision. [Tool contracts](tool-contracts.md) · [Approval policies](../configuration/policies.md#choose-a-shipped-policy)

## Work with files and commands

Ask the model to read or search files in the selected workspace. Open the review when it proposes an edit and inspect the diff before approval. For related changes, `files_patch` can present a multi-file diff in one review. Captured edits appear under `/edits`. Use a checkpoint when you want a snapshot of eligible files beyond the recorded edits.

`files_read` also opens a PNG, JPEG, GIF or WebP picture of up to 5 MiB, so the model can look at a screenshot or a diagram in the workspace. Alsvith knows a picture by its first bytes, not its name, and sends the picture itself with the result. Pictures from MCP tools arrive the same way. A result carries up to four pictures. Each request carries the eight newest pictures from tool results, and an older one gives way to a note, so the model can call the tool again to see it. When the connection sets `images = false`, the model reads a note in place of each picture, and a Gemini model reads one in place of each GIF. [Connection settings](../configuration/models.md#providers)

`files_read` opens a PDF document of up to 10 MiB the same way, and the model reads the document's pages directly. Documents count toward the four attachments of a result and the eight that a request carries from tool results. When the connection sets `documents = false`, the model reads a note in place of each document.

`files_search` matches literal text by default. Set `regex` for a regular expression, `ignore_case` to fold case, `glob` to choose the files, and `context` for up to five lines around each match. `files_list` accepts the same `glob`. A glob without `/` matches file names in any directory, and other globs match workspace-relative paths where `**` crosses directories. Patterns use linear-time matching and have no backreferences or lookaround. Both tools skip paths matched by workspace `.gitignore` files by default. [File discovery settings](../configuration/workspace.md#file-discovery)

The read tools take a `folder` argument when the session has folders beside the workspace, so the model can read a neighbouring repository without changing it. [Added folders](../configuration/workspace.md#added-folders)

```sh
alsvth tools check files_search '{"query":"^fn \\w+_total","regex":true,"glob":"src/**/*.rs","context":2}'
```

Matches print as `path:line: text` and context lines as `path-line- text`. A search returns up to 120 matches and clips long lines. Both tools say when the scan limit ended early, so the model can narrow the directory.

When contained execution is available, `process_run` runs a reviewed command. Under the shipped policies the command sees a copy of the permitted workspace files and can use programs from `/usr/bin`. To build and test a project in place, set `execution.process.mode = "workspace"`. [Let commands change the workspace](../configuration/policies.md#let-commands-change-the-workspace) For a development server or a file watcher, `process_start` keeps a command running while the model reads its output with `process_output` and stops it with `process_stop`. [Keep a command running](../configuration/execution.md#keep-a-command-running) Use `alsvth doctor` to see the host's containment status. To format each edit or to hold a turn open until the tests pass, list your own commands under `execution.checks`. [Check the work with your own commands](../configuration/execution.md#check-the-work-with-your-own-commands) Public web fetches use the active network and tool policy. [Inspect what can leave the workspace](../safety.md#review-effects)

## Look up code

Use `code_outline` to locate definitions in Rust, Python, Go, JavaScript, and TypeScript, including JSX and TSX. Alsvith parses these files locally. Each result gives the workspace path, source line, kind, and name. Give `query` to search the name case-insensitively. Exact matches come first, then prefixes and other substrings. Omit `query` for a sample of definitions across the files found.

```sh
alsvth tools check code_outline '{"directory":"src","query":"handler","limit":20}'
```

Use `directory` and a workspace-relative `glob` to narrow the scan. The tool follows the workspace's read and discovery rules, including `.gitignore`. It returns up to 60 definitions by default and accepts a `limit` from 1 to 160. A scan attempts up to 1,024 supported files and parses up to 16 MiB of source. [File discovery settings](../configuration/workspace.md#file-discovery)

Configure a language server under `language_servers` and the model can ask it about code with `code_lookup`: where a name is defined, implemented, and used, what it is, which symbols a file or the project has, and which errors and warnings a file has. For example, the model can find every caller of a function before changing it, without reading each file. After each edit to a file the server reads, the model also receives the errors the server finds in it. [Look up code with language servers](../configuration/tools.md#look-up-code-with-language-servers)

## Search the web

Give the model a search service under `web_search` and it can look things up with the `web_search` tool, then read a result with `web_fetch`. Each search sends its query to the service and returns titles, links and snippets. Searches are public fetches, so the active policy decides whether each one waits for your approval. Without a service, `web_search` is listed as unavailable and never offered to the model.

```lua
return {
  web_search = {
    provider = "brave",
    credential = "env:BRAVE_API_KEY",
  },
}
```

Use `provider = "tavily"` with a Tavily key, or `provider = "searxng"` with the `endpoint` of a SearXNG instance whose JSON format is turned on. [Search settings](../configuration/tools.md#search-the-web)

## Add a Lua tool

Define a bounded Lua calculation under `custom_tools`. Alsvith exposes it as `lua_NAME` and validates its input and optional output against the declared schemas. Add it to the profile's tool selection. [Tool configuration](../configuration/tools.md#define-a-local-tool) · [Tool commands](../commands/tools.md)
