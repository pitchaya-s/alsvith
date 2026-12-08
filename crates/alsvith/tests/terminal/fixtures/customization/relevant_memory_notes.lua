return {
  defaults = {
    profile = "notes",
  },
  agents = {
    notes = {
      memory = "relevant",
      context = {
        sources = { "memory", "agent" },
      },
    },
  },
  profiles = {
    notes = { agent = "notes" },
  },
}
