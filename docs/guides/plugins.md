# Plugins

A plugin is a folder that adds agents, commands, MCP servers, Lua tools, language servers, workflows, themes and skills in one step. Share a set of them with a team as a Git repository, and install it with one command.

## Install and manage plugins

```sh
alsvth plugins add https://example.com/team/review-kit.git
alsvth plugins add ./review-kit
alsvth plugins list
alsvth plugins update
alsvth plugins remove review-kit --yes
```

`plugins add` copies a local folder, or clones a Git repository at its default branch or at `--ref BRANCH_OR_TAG`. It installs into the `plugins` folder beside your `config.lua`, as `~/.alsvith/plugins/review-kit` for the usual configuration. Alsvith loads the settings with the new plugin before it keeps it, so a plugin that would leave them invalid is removed again with the reason. `plugins update` fetches the newest commit of each plugin that came from Git, and returns a plugin to its previous commit when the new one does not load. [Plugin commands](../commands/plugins.md)

An open terminal reads a new or changed plugin when you run `/reload`.

A plugin can start programs on your machine, such as an MCP server when a session opens or a language server when a file is edited. Install plugins from sources you trust, and read a plugin's `plugin.lua` before you add it.

## Turn plugins off or load one from elsewhere

The `plugins` table in your settings disables installed plugins by name and loads plugins from other folders, such as one you are writing:

```lua
return {
  plugins = {
    disabled = { "review-kit" },
    paths = { "~/src/lint-kit" },
  },
}
```

| Key | Value and effect |
| --- | --- |
| `disabled` | Up to 64 plugin names. Their settings and skills stay out until you remove the name. |
| `paths` | Up to 16 plugin folders to load where they are. A relative path starts at the configuration folder, and `~` at your home folder. `plugins update` and `plugins remove` leave these alone. |

A plugin's name is the name of its folder. Two plugins with the same name cannot load together.

## Write a plugin

A plugin folder holds a `plugin.lua` file. It can also hold a `skills` folder of skill packages and a `commands` folder of [prompt files](../configuration/automation.md#prompt-files).

```text
review-kit/
  plugin.lua
  prompts/reviewer.md
  commands/
    changelog.md
  skills/
    pr-review/SKILL.md
```

`plugin.lua` returns a table like a settings file, with a description and an optional version:

```lua
return {
  description = "Code review helpers for the team",
  version = "1.2.0",
  agents = {
    reviewer = { system_prompt_file = "prompts/reviewer.md", effort = "high" },
  },
  commands = {
    pr = { kind = "skill", skill = "pr-review", description = "Review the open pull request" },
  },
  mcp = {
    tracker = { command = { "node", "server.js" }, cwd = "." },
  },
}
```

A plugin can add entries to `agents`, `commands`, `custom_tools`, `language_servers`, `mcp`, `themes` and `workflows`. It cannot set providers, policies, profiles, schedules or other settings, so it cannot change what runs on its own or what the model is allowed to do. A plugin adds new entries only: it cannot replace an agent, command or theme that Alsvith ships, and two enabled plugins cannot define the same entry.

Paths in a plugin start at its own folder. A `system_prompt_file` must stay inside the plugin, and a relative `cwd` for an MCP server names a folder in it. The Lua in `plugin.lua` runs like a project's settings file, without `alsvith.env`. The file can be up to 256 KiB.

Plugin settings apply before your own, so your `config.lua` can change any entry a plugin adds, such as `mcp.tracker.enabled = false`. `alsvth config explain FIELD` names the plugin file that set a value. The plugin's skills join the skill list with the origin `Plugin`, and `alsvth skills remove` leaves them to the plugin. [Configure skills](../configuration/skills.md)
