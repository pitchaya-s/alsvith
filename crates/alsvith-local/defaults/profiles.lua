return {
  workspace = {
    root = ".",
    share = true,
    list_scope = "workspace",
    discover_instructions = true,
    guide_names = { "AGENTS.md", "CLAUDE.md" },
    guide_max_bytes = 32 * 1024,
    respect_gitignore = true,
    edit_history = { enabled = true, max_entries = 128, max_bytes = 64 * 1024 * 1024 },
    folders = {},
  },
  defaults = {
    profile = "general",
    policy = "ask-for-approval",
  },
  policies = {
    ["ask-for-approval"] = {
      label = "Ask for approval",
      order = 1,
    },
    ["approve-for-me"] = {
      label = "Approve for me",
      order = 2,
      workspace_edit = "allow",
    },
    ["full-access"] = {
      label = "Full access",
      order = 3,
      workspace_edit = "allow",
      public_fetch = "allow",
      process = "allow",
      integration = "allow",
    },
    ["read-only"] = {
      label = "Read only",
      order = 4,
      workspace_edit = "deny",
      public_fetch = "deny",
      process = "deny",
      integration = "deny",
    },
  },
  web_search = {
    results = 5,
    timeout_seconds = 15,
  },
  execution = {
    concurrent_turns = 4,
    queued_requests_per_session = 32,
  },
  agents = {
    general = {
      instructions = "Help with practical tasks, writing, research, planning, and coding. Ask focused\nquestions when a consequential choice depends on missing information. Cite file\npaths or public URLs when using sources.\n",
    },
    code = {
      instructions = "Work through software tasks by understanding the workspace, proposing precise edits,\nand validating the result. Include relevant file paths and test outcomes.\n",
      budgets = {
        steps = 32,
        tool_calls = 64,
        wall_seconds = 900,
      },
    },
    research = {
      instructions = "Investigate questions using available sources. Distinguish direct evidence from inference,\ninclude citations, and identify important uncertainties.\n",
    },
    personal = {
      instructions = "Help with planning, notes, writing, and organization. Make commitments and next steps\nexplicit and keep actions within the user's requested scope.\n",
    },
  },
  profiles = {
    general = { agent = "general" },
    code = { agent = "code" },
    research = { agent = "research" },
    personal = { agent = "personal" },
  },
}
