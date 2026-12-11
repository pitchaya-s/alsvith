return {
  commands = {
    init = {
      kind = "prompt",
      description = "Write or update the workspace guide for agents",
      prompt = [[
Write or update AGENTS.md at the root of this workspace so that an agent new to the project can work in it.

Read the project first: its README, its build and test configuration, and enough of the source to see how it is laid out. Then record what a newcomer cannot find quickly by reading the code:

- what the project is for and how it is laid out
- the exact commands to build, test, lint and run it
- the conventions its code and its commits follow
- anything that must not be done

Keep the file short and specific to this project, and leave out generic advice. When AGENTS.md already exists, keep what is still accurate and correct the rest.]],
    },
  },
  prompt_files = {
    enabled = true,
    paths = {
      user = {
        "~/.alsvith/commands",
        "~/.claude/commands",
        "~/.config/opencode/commands",
      },
      workspace = {
        ".alsvith/commands",
        ".claude/commands",
        ".opencode/commands",
      },
    },
  },
}
