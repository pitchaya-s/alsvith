return {
  ui = {
    keys = {
      global = {
        ["ctrl+b"] = "command.brief",
      },
    },
  },
  commands = {
    brief = {
      kind = "prompt",
      description = "Write an evidence brief",
      prompt = "Research this question and write a brief. Cite original sources and separate evidence, inference, and open questions.",
    },
  },
}
