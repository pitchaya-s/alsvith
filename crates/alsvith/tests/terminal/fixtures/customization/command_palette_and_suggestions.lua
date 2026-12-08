return {
  ui = {
    presentation = {
      command_suggestions = {
        max_rows = 3,
        empty_text = "No command matches this filter.",
      },
    },
    actions = {
      jobs = {
        action = "tasks.open",
        args = { list_scope = "global" },
        label = "Inspect active conversations",
      },
      tasks = {
        enabled = false,
      },
    },
    keys = {
      suggestions = {
        down = "none",
        ["alt+j"] = "suggestions.next",
        ["alt+k"] = "suggestions.previous",
      },
    },
  },
  commands = {
    ["review-plan"] = {
      kind = "prompt",
      description = "Check the plan before proposing changes",
      aliases = { "check-plan" },
      prompt = "Identify the open assumptions, propose a plan, and list the exact actions that would require approval.",
    },
  },
}
