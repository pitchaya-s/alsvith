# Setup and configuration

Use these commands to connect a provider, inspect the Lua Alsvith loaded, or preview changes before reloading. They accept the [global configuration and storage options](index.md#global-options).

## `alsvth setup`

Start the console provider wizard. Choose an account, key, or compatible endpoint and select a model. The wizard can send a small inference request to test the selected model. Use the same `--config` and `--data-dir` afterward so Alsvith can find the new registration. [Set up a provider](../get-started/providers.md)

## `alsvth auth`

| Command | Use |
| --- | --- |
| `alsvth auth providers` | List the provider routes and their labels. |
| `alsvth auth login [ROUTE]` | Connect an account, API key, or endpoint. The default route is `openai` for ChatGPT account sign-in. |
| `alsvth auth list` | Find managed account registrations and their IDs. |
| `alsvth auth logout ACCOUNT` | Disconnect the registration ID shown by `auth list`. Use `--provider ROUTE` for an account route other than the default `openai`. |

The route IDs are `openai`, `openai-api`, `anthropic`, `local`, `gemini`, `gemini-oauth`, `openrouter`, `openrouter-api`, `deepseek`, `groq`, `mistral`, and `xai`. [Account and API key routes](../get-started/providers.md#set-up-an-account-or-key)

### Sign-in options

| Option for `auth login` | Use |
| --- | --- |
| `--account ID` | Reconnect an existing ChatGPT registration. Get its ID from `auth list`. |
| `--no-browser` | Print browser sign-in instructions for an account route so you can open the URL manually. A local callback flow still returns to the machine running Alsvith. |
| `--device` | For OpenRouter sign-in, return an authorization code to Alsvith manually. |
| `--model ID` | Save the chosen model with the new registration when the route supports model selection by ID. |
| `--client-json FILE` | Select the Google Cloud Desktop OAuth client JSON for the `gemini-oauth` route. |
| `--quota-project PROJECT` | Select the Google Cloud quota and billing project for `gemini-oauth`. |

```sh
alsvth auth providers
alsvth auth login openai
alsvth auth list
```

## `alsvth config`

| Command | Use |
| --- | --- |
| `alsvth config check` | Evaluate and validate the selected Lua file and effective settings. |
| `alsvth config edit` | Open the selected Lua file in your editor and save it when the result is valid. |
| `alsvth config defaults` | Print the full shipped configuration as Lua. Use `--json` for machine-readable defaults. |
| `alsvth config show` | Print the effective configuration as Lua, including loaded imports and registrations. |
| `alsvth config explain FIELD` | Look up a dotted setting such as `ui.keys.global.tab` and see its value and source. |
| `alsvth config diff [CANDIDATE]` | Compare current settings against the shipped defaults, or preview an alternate Lua file with the current provider registrations. Use `--json` for changes with JSON Pointer paths. |

`config edit` opens a private copy in `ui.editor`, or in `VISUAL` or `EDITOR` when that setting is unset. Alsvith validates the copy as `config check` would and then replaces the file in one step. It creates a missing file, keeps the permissions of an existing one, and writes through a symbolic link to the file it points to.

An invalid edit leaves the configuration unchanged. Alsvith prints the problem and the path of a private file holding your text. Reopen it with `--from`, and delete that file when you are done. Alsvith also keeps your text when the configuration changed on disk while the editor was open.

```sh
alsvth config edit
alsvth config edit --from /tmp/alsvith-config-Qx6Vo0.lua
```

Use `diff` to review a candidate, then validate that file directly. Use `/reload` to re-read settings in the terminal.

```sh
alsvth config diff ./candidate.lua
alsvth --config ./candidate.lua config check
alsvth config explain ui.presentation.markdown.tables.layout
```

[Lua configuration](../configuration.md)
