return {
  ui = {
    hooks = {
      {
        on = "run_completed",
        visibility = "foreground",
        effect = {
          kind = "notice",
          text = "Turn settled",
        },
      },
      {
        on = "run_completed",
        effect = {
          kind = "script",
          code = [[
            if not event.foreground then
              return { action = "bell" }
            end
          ]],
        },
      },
    },
  },
}
