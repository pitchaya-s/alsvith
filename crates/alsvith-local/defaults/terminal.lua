local function view_keys()
  return {
    up = { action = "view.scroll", args = { direction = "previous" } },
    down = "view.scroll",
    pageup = { action = "view.scroll", args = { direction = "previous", steps = 10 } },
    pagedown = { action = "view.scroll", args = { steps = 10 } },
    wheelup = { action = "view.scroll", args = { direction = "previous", steps = 3 } },
    wheeldown = { action = "view.scroll", args = { steps = 3 } },
    escape = "view.dismiss",
  }
end

local review_keys = view_keys()
review_keys["ctrl+y"] = "review.approve"
review_keys["ctrl+r"] = "review.remember"
review_keys["ctrl+n"] = "review.decline"
local detail_keys = view_keys()
detail_keys.f3 = "panel.focus"
local question_keys = view_keys()
question_keys.up = { action = "question.move", args = { direction = "previous" } }
question_keys.down = "question.move"
question_keys.enter = "question.accept"
question_keys.tab = "question.mode"
question_keys["shift+tab"] = "question.previous"
question_keys.space = "question.toggle"
question_keys["ctrl+j"] = "question.newline"
question_keys["ctrl+n"] = "question.skip"
local plan_keys = view_keys()
plan_keys.f3 = "panel.focus"
plan_keys["ctrl+y"] = "plan.apply"
plan_keys["ctrl+n"] = "plan.discard"
plan_keys.r = "plan.revise"
plan_keys.enter = "plan.submit_revision"
plan_keys["ctrl+j"] = "editor.newline"
plan_keys["ctrl+z"] = "editor.undo"
plan_keys["alt+z"] = "editor.redo"

return {
  ui = {
    theme = "terminal",
    displays = {
      presets = {
        workbench = {
          label = "Live inspector and tool previews",
          layout = "split", placement = "inspector", tool_preview = 2,
          left = { "policy", "workspace", "agent" },
          right = { "model", "context", "tasks", "queue", "processes" },
        },
        reading = {
          label = "Quiet reading column with extra space",
          layout = "focus", density = "spacious", reading_width = 84, reasoning = "hidden",
        },
        trace = {
          label = "Dense transcript with request metrics",
          layout = "transcript", density = "compact", reasoning = "expanded",
          tool_preview = 4, line_numbers = true,
          left = { "policy", "agent", "tasks" },
          right = { "tokens", "cost", "latency", "context" },
        },
      },
    },
    layout = "adaptive",
    input = "standard",
    mouse = true,
    enhanced_keys = true,
    reading_width = alsvith.null,
    composer_lines = 7,
    picker = {
      sort_by = "relevance", placement = "fullscreen", name_share = 60, show_keys = true,
      placements = { commands = "popup", tasks = "inspector" },
      popup_width = 88, popup_height = 18,
      command_pins = { "sessions", "new", "tasks", "agents", "workspace", "model", "policy", "display" },
    },
    shell = {
      enabled = true,
      prefix = "!",
      pause = true,
      share = false,
      share_placeholder = "[Output of {command} +{lines} lines]",
    },
    mentions = { mcp_resources = true, resource_placeholder = "[@{mention} +{lines} lines]" },
    diff = { untracked = true, max_bytes = 1048576 },
    find = { limit = 200, newest_first = true },
    paste = {
      attach_extensions = { "png", "jpg", "jpeg", "gif", "webp", "pdf" },
      collapse_lines = 10,
      placeholder = "[Pasted text #{number} +{lines} lines]",
      picture_commands = {
        { "wl-paste", "--type", "image" },
        { "xclip", "-selection", "clipboard", "-target", "image/png", "-out" },
      },
      picture_name = "pasted picture {number}",
    },
    reviews = { auto_open = "local", placement = "inline" },
    questions = { auto_open = "local", placement = "inline" },
    status = {
      left = { "policy", "archive", "imported", "workspace", "agent" },
      center = { "run" },
      right = { "context", "tasks", "queue", "processes", "todo", "effort", "model" },
    },
    tools = { todo_update = "expanded" },
    keys = {
      global = {
        f1 = "commands.open",
        f2 = "review.open",
        f3 = "panel.focus",
        f4 = "question.open",
        ["ctrl+p"] = "commands.open",
        ["ctrl+r"] = "history.open",
        ["ctrl+t"] = "tasks.open",
        ["alt+up"] = "history.previous",
        ["alt+down"] = "history.next",
        ["ctrl+z"] = "editor.undo",
        ["alt+z"] = "editor.redo",
        ["shift+enter"] = "editor.newline",
        ["ctrl+j"] = "editor.newline",
        ["alt+e"] = "editor.external",
        ["ctrl+v"] = "picture.paste",
        ["ctrl+f"] = "transcript.find",
        ["alt+y"] = "transcript.copy",
        rightclick = "transcript.copy",
        tab = "policy.cycle",
        ["ctrl+space"] = "editor.complete_or_focus",
        wheelup = "transcript.scroll_up",
        wheeldown = "transcript.scroll_down",
        pageup = "transcript.page_up",
        pagedown = "transcript.page_down",
        ["alt+pageup"] = "transcript.older_page",
        ["alt+pagedown"] = "transcript.newer_page",
        ["ctrl+end"] = "transcript.follow",
      },
      insert = {
        enter = "editor.submit",
      },
      editing = {
        left = "left",
        right = "right",
        up = "up",
        down = "down",
        home = "line_start",
        ["end"] = "line_end",
        ["ctrl+a"] = "line_start",
        ["ctrl+e"] = "line_end",
        ["ctrl+left"] = "word_left",
        ["alt+left"] = "word_left",
        ["alt+b"] = "word_left",
        ["ctrl+right"] = "word_right",
        ["alt+right"] = "word_right",
        ["alt+f"] = "word_right",
        backspace = "delete_left",
        ["ctrl+h"] = "delete_left",
        delete = "delete_right",
        ["ctrl+backspace"] = "delete_word_left",
        ["alt+backspace"] = "delete_word_left",
        ["ctrl+delete"] = "delete_word_right",
        ["alt+delete"] = "delete_word_right",
        ["alt+d"] = "delete_word_right",
        ["ctrl+w"] = "delete_to_whitespace",
        ["ctrl+u"] = "delete_to_line_start",
        ["ctrl+k"] = "delete_to_line_end",
        escape = "normal_mode",
      },
      editing_normal = {
        i = "insert_mode",
        a = "append",
        ["/"] = "start_command",
        h = "left",
        left = "left",
        l = "right",
        right = "right",
        j = "down",
        down = "down",
        k = "up",
        up = "up",
        b = "word_left",
        w = "word_right",
        ["0"] = "line_start",
        home = "line_start",
        ["$"] = "line_end",
        ["end"] = "line_end",
        x = "delete_right",
        delete = "delete_right",
        u = "undo",
      },
      suggestions = {
        up = "suggestions.previous",
        down = "suggestions.next",
        pageup = "suggestions.page_previous",
        pagedown = "suggestions.page_next",
        tab = "suggestions.accept",
        escape = "suggestions.dismiss",
      },
      picker = {
        f3 = "panel.focus",
        up = { action = "picker.move", args = { direction = "previous" } },
        down = "picker.move",
        pageup = { action = "picker.move", args = { direction = "previous", steps = 8 } },
        pagedown = { action = "picker.move", args = { steps = 8 } },
        wheelup = { action = "picker.move", args = { direction = "previous" } },
        wheeldown = "picker.move",
        escape = "picker.dismiss",
        enter = "picker.accept",
        tab = "picker.accept",
        backspace = "picker.delete_query_char",
        ["ctrl+u"] = "picker.clear_query",
      },
      pickers = {
        workspaces = { tab = "none" },
        sessions = { ["ctrl+e"] = "picker.organize" },
        branches = { ["ctrl+e"] = "picker.organize" },
        tasks = { ["ctrl+x"] = "picker.cancel" },
        queue = { ["ctrl+x"] = "picker.cancel" },
        grants = { ["ctrl+x"] = "picker.cancel" },
        checkpoints = { ["ctrl+t"] = "picker.toggle" },
        tools = { space = "picker.toggle" },
        mcp = { space = "picker.toggle", ["ctrl+e"] = "picker.edit", ["ctrl+r"] = "picker.reconnect" },
        skills = { space = "picker.toggle", ["ctrl+e"] = "picker.edit" },
      },
      review = review_keys,
      question = question_keys,
      plan = plan_keys,
      organization = {
        escape = "view.dismiss",
        enter = "organization.save",
        tab = "organization.next",
        ["shift+tab"] = "organization.previous",
        space = "organization.toggle_archive",
      },
      detail = detail_keys,
      normal = {
        enter = "editor.submit",
      },
      transcript = {
        enter = "transcript.toggle",
        space = "transcript.toggle",
        j = "transcript.next",
        down = "transcript.next",
        k = "transcript.previous",
        up = "transcript.previous",
        g = "transcript.first",
        home = "transcript.first",
        ["end"] = "transcript.follow",
        o = "transcript.open_source",
        y = "transcript.copy",
      },
    },
    actions = {
      new = {
        action = "session.new",
        label = "Start a conversation",
      },
      sessions = {
        action = "sessions.open",
        label = "Search or resume sessions",
      },
      archives = {
        action = "sessions.open",
        label = "Find archived conversations",
        args = { archive = "archived" },
      },
      organize = {
        action = "session.organize",
        label = "Edit the conversation title, folder and tags",
      },
      rename = {
        action = "session.rename",
        label = "Rename the conversation",
      },
      archive = {
        action = "session.archive",
        label = "Archive the conversation",
      },
      unarchive = {
        action = "session.unarchive",
        label = "Return the conversation to active lists",
      },
      resume = {
        action = "session.resume",
        label = "Resume by session ID",
        takes_argument = true,
      },
      export = {
        action = "session.export",
        label = "Save conversation text and details to a new bundle file",
        takes_argument = true,
      },
      import = {
        action = "session.import",
        label = "Open a conversation bundle with the current settings",
        takes_argument = true,
      },
      branch = {
        action = "session.branch",
        label = "Branch the current conversation",
      },
      fork = {
        action = "session.fork",
        label = "Branch before an earlier turn and edit its prompt",
      },
      rewind = {
        action = "session.rewind",
        label = "Review undoing saved workspace edits from an earlier turn",
        args = { sort_by = "source_order" },
      },
      ["rewind-all"] = {
        action = "session.rewind",
        label = "Review rewinding the conversation and saved workspace edits together",
        args = { sort_by = "source_order", include_conversation = true },
      },
      redo = {
        action = "session.redo",
        label = "Review restoring the latest rewind",
      },
      ["rewind-chat"] = {
        action = "session.timeline",
        label = "Rewind this conversation to an earlier prompt",
        args = { conversation = "turns", sort_by = "source_order", stage_prompt = true },
      },
      timeline = {
        action = "session.timeline",
        label = "Browse earlier views of this conversation",
        args = { conversation = "saved", sort_by = "source_order" },
      },
      branches = {
        action = "session.branches",
        label = "Browse related conversations",
        args = { sort_by = "source_order" },
      },
      provider = {
        action = "provider.open",
        label = "Switch or connect a model provider",
      },
      model = {
        action = "model.open",
        label = "Switch models or enter a model ID",
      },
      effort = {
        action = "effort.open",
        label = "Set reasoning effort",
      },
      layout = {
        action = "layout.open",
        label = "Choose a terminal layout",
      },
      display = {
        action = "display.open",
        label = "Choose a display preset",
      },
      theme = {
        action = "theme.open",
        label = "Choose a color theme",
      },
      profile = {
        action = "profile.open",
        label = "Load a profile",
      },
      agents = {
        action = "agents.open",
        args = { profile_first = true },
        label = "Choose an agent",
        aliases = { "agent" },
      },
      policy = {
        action = "policy.open",
        label = "Change tool approvals",
      },
      tasks = {
        action = "tasks.open",
        label = "Inspect concurrent work",
      },
      review = {
        action = "review.open",
        label = "Review pending tool actions",
      },
      grants = {
        action = "grants.open",
        label = "Inspect or revoke saved approvals",
      },
      edits = {
        action = "edits.open",
        label = "Find and restore saved workspace edits",
      },
      checkpoint = {
        action = "checkpoint.save",
        label = "Save a named workspace checkpoint",
        takes_argument = true,
      },
      checkpoints = {
        action = "checkpoints.open",
        label = "Review and restore workspace checkpoints",
        args = { sort_by = "source_order" },
      },
      questions = {
        action = "question.open",
        label = "Answer pending model questions",
      },
      queue = {
        action = "queue.open",
        label = "Inspect, withdraw, or start queued requests",
      },
      steer = {
        action = "session.steer",
        label = "Send a correction to the running turn",
      },
      plan = {
        action = "session.plan",
        label = "Plan a task with read-only tools",
        takes_argument = true,
      },
      plans = {
        action = "plan.open",
        label = "Inspect, revise or approve a saved plan",
      },
      background = {
        action = "editor.submit",
        args = { delivery = "background" },
        label = "Send a turn to the supervisor",
        takes_argument = true,
      },
      pause = {
        action = "session.pause",
        label = "Pause at the next execution boundary",
      },
      continue = {
        action = "session.continue",
        label = "Resume the paused turn",
      },
      context = {
        action = "context.open",
        label = "Inspect context and sources",
      },
      diff = {
        action = "diff.open",
        label = "Show the workspace's uncommitted changes",
      },
      ["code-review"] = {
        action = "session.code_review",
        label = "Review Git changes with the model",
        takes_argument = true,
      },
      find = {
        action = "transcript.find",
        label = "Find messages in this conversation",
        takes_argument = true,
      },
      picture = {
        action = "picture.paste",
        label = "Attach the picture on the clipboard",
      },
      processes = {
        action = "processes.open",
        label = "Show the commands the model left running",
      },
      ["stop-process"] = {
        action = "processes.stop",
        label = "Stop a command the model left running, by number or all",
        takes_argument = true,
      },
      compact = {
        action = "context.compact",
        label = "Summarize earlier conversation context",
      },
      tools = {
        action = "tools.open",
        label = "Inspect tools and permission decisions",
      },
      mcps = {
        action = "mcp.open",
        label = "Manage MCP connections for this session",
      },
      skills = {
        action = "skills.open",
        label = "Browse installed skills",
      },
      skill = {
        action = "skill.use",
        label = "Apply a skill to the next turn",
        takes_argument = true,
      },
      workspace = {
        action = "workspace.open",
        label = "Select a folder and workspace sharing",
      },
      attach = {
        action = "source.attach",
        label = "Attach a workspace text file",
      },
      ["clear-attachments"] = {
        action = "source.clear",
        label = "Clear selected attachments",
      },
      history = {
        action = "history.open",
        label = "Search prompt history",
      },
      reload = {
        action = "config.reload",
        label = "Apply validated settings",
      },
      quit = {
        action = "application.quit",
        label = "Exit the terminal",
      },
      commands = {
        action = "commands.open",
        label = "List commands and their keys",
        aliases = { "help" },
      },
      shell = {
        action = "shell.run",
        label = "Run a command of your own in the workspace folder",
        takes_argument = true,
      },
      edit = {
        action = "editor.external",
        label = "Edit the draft in your external editor",
      },
      copy = {
        action = "transcript.copy",
        label = "Copy the selected transcript entry",
      },
      memory = {
        action = "memory.open",
        label = "Open scoped local notes",
      },
      remember = {
        action = "memory.save",
        label = "Save a note as title | content",
        takes_argument = true,
      },
    },
    hooks = {
      {
        on = "run_completed",
        visibility = "background",
        effect = {
          kind = "notice",
          text = "Finished in background",
        },
      },
    },
  },
  notifications = {
    unfocused = {
      approval = { alert = "desktop", text = "Alsvith: Approval needed" },
      question = { alert = "desktop", text = "Alsvith: Question waiting" },
      finished = { alert = "desktop", text = "Alsvith: Turn finished" },
      failed = { alert = "desktop", text = "Alsvith: Turn failed" },
    },
  },
  themes = {
    terminal = {
      label = "Soft colors for a dark terminal",
      accent = "#86D4C2",
      muted = "#A2B1C4",
      warning = "#F1C27B",
      success = "#8FD3A2",
      danger = "#FF9B9C",
      composer_background = "#202B38",
      composer_foreground = "#E7EDF5",
      panel_background = "#20242C",
      panel_foreground = "#E7EDF5",
      selection_background = "#29443F",
      selection_foreground = "#EAF8F3",
      diff_added_background = "#23352D",
      diff_removed_background = "#38272F",
    },
    light = {
      label = "Deeper colors for a light terminal",
      accent = "#00707A",
      muted = "#5C6773",
      warning = "#8A5300",
      success = "#1D7A3A",
      danger = "#A32237",
      composer_background = "#E6ECF2",
      composer_foreground = "#16202B",
      panel_background = "#F0F3F6",
      panel_foreground = "#16202B",
      selection_background = "#D6EBE7",
      selection_foreground = "#152F31",
      diff_added_background = "#DDF2E5",
      diff_removed_background = "#F6E3E7",
    },
    contrast = {
      label = "Bright, saturated colors for a dark terminal",
      accent = "#00FFFF",
      warning = "#FFFF00",
      success = "#00FF00",
      danger = "#FF6B6B",
      composer_background = "#000000",
      composer_foreground = "#FFFFFF",
      panel_background = "#282828",
      selection_background = "#00FFFF",
      selection_foreground = "#000000",
    },
  },
}
