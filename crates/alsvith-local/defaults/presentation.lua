return {
  ui = {
    presentation = {
      density = "standard",
      tool_preview = 0,
      edit_preview = 6,
      collapsed_marker = "[+]",
      expanded_marker = "[-]",
      slots = { "header", "transcript", "composer", "status", "hints" },
      header = { "title", "metadata" },
      inspector = { "recipient", "model", "access", "last_request", "tokens", "timing", "context" },
      tool_title = "{tool.label}{?tool.has_source} {tool.source}{/}",
      renderers = {
        files_read = {
          label = "Read",
        },
        files_search = {
          label = "Search",
        },
        files_list = {
          label = "List files",
        },
        files_edit = {
          label = "Edit",
        },
        files_replace = {
          label = "Replace",
        },
        files_patch = {
          label = "Patch",
        },
        git_inspect = {
          label = "Git",
        },
        process_run = {
          label = "Command",
        },
        web_fetch = {
          label = "Fetch",
        },
        todo_update = {
          label = "To-do",
        },
      },
      labels = {
        user = "",
        assistant = "",
        empty_transcript = "",
        composer_placeholder = "Ask a question or give the assistant a task.",
        composer = "",
        composer_normal = "Normal mode",
        streaming = "",
        window_title = "{?review_pending}Approval needed · {/}{?question_pending}Question · {/}{title} · Alsvith",
      },
      welcome = {
        enabled = true,
        width = 82,
        header = { "welcome_title", "metadata" },
        commands = { "sessions", "workspace", "profile", "tools", "tasks", "skills", "mcps", "display" },
        descriptions = {
          sessions = "Resume a conversation",
          workspace = "Choose a project",
          profile = "Switch profiles",
          tools = "Review permissions",
          tasks = "Monitor running work",
          skills = "Browse installed skills",
          mcps = "Manage connections",
          display = "Change display preset",
        },
        command_style = { foreground = "accent", bold = true },
      },
      composer = {
        focus_rail = true,
        rail_style = { foreground = "surface", background = "accent" },
      },
      user_message = {
        style = { foreground = "surface_text", background = "surface" },
        rail = { text = "▎ ", style = { foreground = "accent" } },
        label_style = { foreground = "accent", bold = true },
        size = { indent = 1 },
        markdown = false,
      },
      reasoning = {
        enabled = true,
        expanded = false,
        label = "Reasoning summary",
        style = { foreground = "muted" },
      },
      todo = {
        pending = { marker = { text = "☐ " } },
        in_progress = {
          marker = { text = "▸ ", style = { foreground = "accent" } },
          style = { bold = true },
        },
        done = {
          marker = { text = "☑ ", style = { foreground = "success" } },
          style = { foreground = "muted" },
        },
      },
      markdown = {
        paragraphs = { size = { after = 1 } },
        headings = {
          style = { foreground = "accent", bold = true },
          levels = {
            h1 = { style = { underline = true } },
          },
        },
        code_blocks = {
          size = { after = 1 },
          language_style = { foreground = "accent" },
          keyword_style = { foreground = "accent", bold = true },
          line_number_style = { foreground = "muted", dim = true },
        },
        tables = {
          border = "rounded",
          size = { after = 1 },
          header_style = { foreground = "accent", bold = true },
          border_style = { foreground = "muted" },
        },
        block_quotes = {
          size = { after = 1 },
          marker = { text = "| ", style = { foreground = "accent" } },
        },
        lists = {
          bullets = { "•", "◦", "▪" },
          checked = "☑",
          unchecked = "☐",
          marker_style = { foreground = "accent" },
        },
        horizontal_rules = {
          character = "─",
          size = { after = 1 },
          style = { foreground = "muted", dim = true },
        },
        links = {
          style = { foreground = "accent", underline = true },
          destination_style = { foreground = "muted", dim = true },
        },
        inline_code = { foreground = "accent" },
        strong = { bold = true },
        emphasis = { italic = true },
        strikethrough = { strikethrough = true },
      },
      command_suggestions = {
        enabled = true,
        max_rows = 6,
        empty_text = "No matching commands",
        hints = {
          {
            action = "suggestions.next",
            label = "browse",
          },
          {
            action = "suggestions.accept",
            label = "complete",
          },
          {
            action = "suggestions.dismiss",
            label = "dismiss",
          },
        },
      },
      status = {
        left = { "status_left" },
        center = { "status_center" },
        right = { "status_right" },
      },
      components = {
        recipient = { text = "Agent   {agent}", style = "heading" },
        model = { text = "{model}" },
        access = { text = "{policy}" },
        last_request = { text = "Last request", style = "heading", when = "has_request" },
        tokens = { text = "{tokens}", when = "has_request" },
        timing = { text = "{latency}{?has_cost}   {cost}{/}", when = "has_request" },
        context = { text = "{context}", when = "has_context" },
        welcome_title = {
          text = "Alsvith   /   {agent}{?has_display}   /   {display}{/}",
          style = "heading",
        },
        title = {
          text = "{title}",
          style = "heading",
        },
        metadata = {
          text = "{metadata}",
          when = "has_metadata",
          min_height = 8,
        },
        status_left = {
          text = "{status.left}",
        },
        status_center = {
          text = "{status.center}",
        },
        status_right = {
          text = "{status.right}",
        },
      },
    },
  },
}
