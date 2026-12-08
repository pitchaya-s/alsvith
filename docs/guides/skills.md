# Skills

A skill is a `SKILL.md` package of reusable instructions. Skills help the model follow a procedure you select for a request.

## Find and install skills

Place a `SKILL.md` in a discovered package folder, or install a local instruction file with the CLI.

```sh
alsvth skills install ./SKILL.md
alsvth skills list --all
alsvth skills show SKILL_NAME
```

Open `/skills` to browse files and groups or change which ones are enabled for the conversation. Use names, paths, or `@GROUP` selectors to customize discovery and selection in Lua. [Skill discovery and groups](../configuration/skills.md)

## Apply a skill

Use `/skill SKILL_NAME` to apply an instruction to a request. If several files share the name, Alsvith warns and applies the selection to each match. Choose a path to select one file.

```sh
alsvth skills run SKILL_NAME "Review the project notes and summarize the next actions."
```

Use `--enable-skill-group @GROUP` or `--disable-skill-group @GROUP` for a single CLI invocation. [Skill commands](../commands/skills.md)
