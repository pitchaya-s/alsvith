# Configure skills

## Discover and group skills

A skill is a package with a `SKILL.md` file. The usual user roots include `~/.alsvith/skills` and `~/.agents/skills`. The workspace has its own search roots, including `.alsvith/skills`. Set `skills.paths.user` and `skills.paths.workspace` to choose your roots.

```lua
return {
  skills = {
    default = "on",
    paths = {
      user = { "~/.alsvith/skills", "~/.agents/skills" },
      workspace = { ".alsvith/skills", "team/skills" },
    },
    groups = {
      python = { "python-review", "team/skills/pytest/SKILL.md" },
    },
    exclude = { "draft-skill" },
  },
  profiles = {
    code = {
      skills = { default = "off", include = { "@python" } },
    },
  },
}
```

This profile starts with the `@python` group selected and inherits the search roots in the root table. Use names, paths, or `@GROUP` in your selectors. [Browse and apply skills](../guides/skills.md)

### Skill options

Set these fields at `skills` or override them under `profiles.NAME.skills`.

| Key | Value and effect |
| --- | --- |
| `default` | `"on"` by default. Use `"off"` to select only included skills. |
| `include` | List of names, paths, or `@group` selectors to enable. |
| `exclude` | List of selectors to withhold. Takes precedence over includes. |
| `paths.user` | Up to 16 user search roots. Supports home-relative and absolute paths. |
| `paths.workspace` | Up to 16 workspace-relative search roots. |
| `groups` | Map of group names to lists of selectors, including other groups. References must be acyclic. |

Shipped user roots include `~/.alsvith/skills`, `~/.agents/skills`, `~/.claude/skills`, `~/.config/opencode/skills`, `~/.pi/agent/skills`, and `~/.codex/skills`. Workspace roots are `.alsvith/skills`, `.agents/skills`, `.claude/skills`, `.opencode/skills`, and `.pi/skills`. Each package provides a `SKILL.md` file.

A name can match several files. Alsvith warns and applies a selection to each match. A path selects the package or instruction file directly. [Skill commands](../commands/skills.md#alsvth-skills)
