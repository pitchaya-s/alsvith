# Configure tools

## Tool filters

Use `profiles.NAME.tools` to choose which eligible tools the profile offers to the model.

| Key | Value | Effect |
| --- | --- | --- |
| `default` | `"on"` by default or `"off"` | Start with all eligible tools or an empty selection. |
| `include` | List of names, empty by default | Add exact tools to the selection. |
| `exclude` | List of names, empty by default | Remove exact tools. Exclusions take precedence. |

Use exact model-facing tool names. Run `alsvth tools list --all` for the names and availability reasons under your selected provider and workspace. Use an approval policy to control when an eligible tool requires review. [Tool contracts](../guides/tool-contracts.md) · [Approval policies](policies.md)

## Search the web

`web_search` chooses the search service behind the `web_search` tool. The tool stays unavailable until `provider` is set.

| Key | Value | Effect |
| --- | --- | --- |
| `provider` | `"brave"`, `"tavily"` or `"searxng"`. Unset by default | Send searches to the Brave Search API, the Tavily API, or a SearXNG instance. |
| `endpoint` | URL. The service's search address by default | Send searches to another address, such as a gateway of your own. SearXNG has no default, so give its `/search` address. The address must use HTTPS or an HTTP loopback IP. |
| `credential` | `env:NAME` or `keyring:NAME`. Unset by default | Read the API key that Brave and Tavily require. For SearXNG it is optional and sent as a bearer token. |
| `results` | 1–10, `5` | Return this many results when the model does not ask for a number. |
| `timeout_seconds` | 1–60, `15` | Stop a search that takes longer. |

A search is a `public_fetch` effect, so the policy's `public_fetch` rule and `tool_rules.web_search` decide whether it needs approval. A search follows no redirects, uses no proxy and keeps no cookies, and only titles, links and snippets reach the model. [Approval policies](policies.md)

## Look up code with language servers

`language_servers` names the language servers behind the `code_lookup` tool. The model asks one where a name is defined or implemented, where it is used, what hovering over it shows, which symbols a file or the project has, and what errors and warnings a file has. The tool stays unavailable until a server is configured. Alsvith starts each server the first time the model asks about a file it reads, and stops it when the conversation closes or its settings are reloaded.

```lua
return {
  execution = {
    process = {
      path = { "~/.cargo/bin" },
      read = { "~/.cargo", "~/.rustup" },
    },
  },
  language_servers = {
    rust = {
      command = { "rust-analyzer" },
      extensions = { "rs" },
      writable = { "target" },
      settings = { ["rust-analyzer"] = { cargo = { buildScripts = { enable = false } } } },
    },
    typescript = {
      command = { "typescript-language-server", "--stdio" },
      extensions = { "ts", "tsx", "js", "jsx" },
      languages = { tsx = "typescriptreact", js = "javascript", jsx = "javascriptreact" },
      contained = false,
    },
  },
}
```

| Key under `language_servers.NAME` | Value | Effect |
| --- | --- | --- |
| `command` | Program and up to 63 arguments | Start the server, which speaks the Language Server Protocol on its standard input and output. |
| `extensions` | 1–32 extensions without the dot | Ask this server about files with these extensions. Two enabled servers cannot share one. |
| `languages` | Extension to language identifier. Empty by default | Name the language of a file to the server. Other extensions use the server's name, such as `rust`. |
| `initialization_options` | Table. Unset by default | Send these options when the server starts, as the server documents them. |
| `settings` | Table. Unset by default | Answer the server's questions about its settings, by section, and send them when it starts. |
| `env` | Up to 64 variables. Empty by default | Set these variables for the server. |
| `contained` | `true` | Run the server in the sandbox. See below. |
| `writable` | Up to 32 workspace folders. Empty by default | Let a contained server change these folders, such as its build output. Alsvith creates a missing one. |
| `start_seconds` | 1–600, `60` | How long a new server has to start and to report that it read the project. |
| `request_seconds` | 1–300, `20` | Stop waiting for one answer after this long. |
| `diagnostics_seconds` | 0–120, `5` | How long the `diagnostics` operation, and the check after an edit, waits for a server that reports problems on its own. |
| `after_edit` | `"errors"`, `"warnings"`, or `"off"`. Default `"errors"` | What the server reports to the model after the model changes a file it reads. `"warnings"` reports errors and warnings. |
| `enabled` | `true` | `false` keeps the entry without starting the server. |

A contained server runs in the same Linux sandbox as workspace commands. It reads the workspace and cannot change it, except for the `writable` folders. It has no network, and paths under `execution.process.hide` look empty to it. It finds programs and reads folders through `execution.process.path`, `read`, `write`, `env`, and `pass_env`, so give it the toolchain it needs there. A server analyzes the project, and some run its build scripts, so keep untrusted projects contained. With `contained = false` the server runs as you, in the workspace folder, with only a few variables such as `PATH` and `HOME` from Alsvith's environment.

`code_lookup` is a `workspace_read` effect, and it answers about files the file tools may read. Lines and the place of a name on a line count from 1. rust-analyzer needs the `rust-src` component to read the standard library, for example inside `println!`. [Approval policies](policies.md)

### Check each edit

After `files_edit`, `files_replace`, or `files_patch` changes a file that a server reads, Alsvith shows the server the new contents and adds what it finds to the end of the tool's result, so the model sees a mistake in the same step that made it:

```text
[The rust language server reports these errors in src/main.rs after this change:
src/main.rs:7:5: error: cannot find value `total` in this scope [E0425] (rustc)]
```

A clean file gets a one-line note that the server found no errors. The report lists the problems in the whole file, including ones that were there before the change. A patch reports on up to eight changed files, and files no server reads get no note. The first edit to a file type starts its server, which can take up to `start_seconds` while it reads the project. Some servers check a file only when it is saved to disk and report nothing in time, and the note then says so. Set `after_edit = "off"` for such a server, or rely on a [command after the tool](execution.md#check-the-work-with-your-own-commands) instead.

The check runs whenever a server is configured, including when `code_lookup` is not offered to the model.

## Define a local tool

Each `custom_tools` entry supplies a description, an input schema, an optional output schema, and a bounded Lua handler.

```lua
return {
  custom_tools = {
    seats = {
      description = "Count the seats across two workshop rooms.",
      input_schema = {
        type = "object",
        required = { "first", "second" },
        properties = { first = { type = "integer" }, second = { type = "integer" } },
      },
      output_schema = {
        type = "object",
        required = { "total" },
        properties = { total = { type = "integer" } },
      },
      script = "return { total = args.first + args.second }",
    },
  },
}
```

This tool appears as `lua_seats`. Include it in an explicit profile tool list to offer it to the model. The `local_compute` policy controls whether a Lua tool can run automatically or requires approval. Inputs and outputs are checked against their contracts. Keep handler data in `args` and return a JSON-compatible value. [Inspect the tool catalog](../guides/tools.md#inspect-tool-access)

### Lua tool options

Each `custom_tools.NAME` entry creates model-facing tool `lua_NAME`.

| Field | Value and effect |
| --- | --- |
| `description` | Required user-readable explanation passed to the model. |
| `input_schema` | Required JSON Schema table for the call's arguments. |
| `output_schema` | Optional JSON Schema table for the result. |
| `script` | Required Lua code. Read the validated input as `args` and return a JSON-compatible value. |
| `timeout_ms` | Milliseconds of execution, 10–5,000, default 500. |
