# Skill commands

Use the CLI to inspect discovered skills, install an instruction file, or apply instructions to a turn. The workspace and profile determine which files are discovered and enabled. [Skill configuration](../configuration/skills.md)

## `alsvth skills`

| Command | Use |
| --- | --- |
| `alsvth skills list` | List found skills and any validation issues. Add `--all` to include disabled entries. |
| `alsvth skills groups` | List groups and their active members under the selected profile. |
| `alsvth skills show SELECTOR` | Inspect a skill by name, package path, or instruction file path. A name may show several matching sources. |
| `alsvth skills install FILE` | Install a local `SKILL.md` instruction file. |
| `alsvth skills remove SELECTOR --yes` | Confirm removal of matching installed instruction files. Package resources stay in place. |
| `alsvth skills run SELECTOR [PROMPT]` | Run a turn that applies the selected instructions. |

`list`, `groups`, and `show` accept `--json` for inspection from scripts. Use `--enable-skill-group @GROUP` or `--disable-skill-group @GROUP` to change the selection for an invocation. [Global options](index.md#global-options)

## Run with a skill

```sh
alsvth skills show python-review
alsvth skills run python-review "Review the project's tests and summarize any gaps."
```

`skills run` accepts the same [request options](conversations.md#request-options) as `run`, including session resumption, attachments, and background delivery. Quote a prompt with spaces. Omit it to run with the selected skill instructions and an empty prompt argument. [Use a skill in the terminal](../guides/skills.md#apply-a-skill)
