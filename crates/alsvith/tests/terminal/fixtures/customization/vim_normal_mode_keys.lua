return {
  ui = {
    input = "vim",
    presentation = {
      components = {
        mode_badge = {
          text = "{mode}",
        },
      },
      status = {
        left = { "mode_badge" },
      },
    },
    keys = {
      normal = {
        s = "sessions.open",
      },
    },
  },
}
