return {
  ui = {
    keys = {
      global = {
        ["ctrl+k"] = "submap.enter.navigate",
      },
      submaps = {
        navigate = {
          label = "Navigation keys",
          mode = "sticky",
          bindings = {
            p = "submap.enter.pages",
            r = "config.reload",
          },
        },
        pages = {
          label = "Page commands",
          bindings = {
            c = "context.open",
            h = "history.open",
          },
        },
      },
    },
  },
}
