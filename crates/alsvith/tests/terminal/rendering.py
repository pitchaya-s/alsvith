import base64
import os

import pexpect

from .fixture import (
    BARE_URL, BINARY, COPY_URL, FENCED_REPLY, MARKDOWN_EXAMPLE, Display, local_settings,
    turn, wait_for, wait_until, write_config,
)


PAGE_UP = "\x1b[5~"
PAGE_DOWN = "\x1b[6~"
WHEEL_UP = "\x1b[<64;20;14M"
WHEEL_DOWN = "\x1b[<65;20;14M"
FOLLOW = "\x1b[1;5F"


def scrolling_and_tables(root, port):
    folder = root / "transcript-rendering"
    folder.mkdir()
    config = folder / "config.lua"
    settings = local_settings(port)
    write_config(config, settings)
    args = ["--config", str(config), "--data-dir", str(folder / "data")]
    env = {key: value for key, value in os.environ.items() if not key.startswith("ALSVITH_")}
    env["TERM"] = "xterm-256color"

    with pexpect.spawn(str(BINARY), args, env=env, encoding="utf-8", timeout=12,
                       dimensions=(28, 100)) as terminal:
        terminal.logfile_read = Display(100, 28)
        wait_for(terminal, "Ask a question")
        turn(terminal, "Start the scroll check.")
        wait_for(terminal, "Ready")
        wait_for(terminal, "PgUp scroll")
        for number in range(1, 15):
            marker = f"Scroll marker {number:02}"
            turn(terminal, marker)
            wait_for(terminal, marker)
            wait_for(terminal, "Ready")

        terminal.send("Keep this draft")
        wait_for(terminal, "> Keep this draft")
        terminal.send(WHEEL_UP * 3)
        wait_for(terminal, "Scroll marker 14", present=False)
        terminal.send("!")
        wait_for(terminal, "> Keep this draft!")
        terminal.send(WHEEL_DOWN * 3)
        wait_for(terminal, "Scroll marker 14")
        terminal.send("\x7f" * len("Keep this draft!"))

        terminal.send(PAGE_UP)
        wait_for(terminal, "Scroll marker 14", present=False)
        terminal.send(PAGE_UP * 12)
        wait_for(terminal, "Scroll marker 01")
        terminal.send(PAGE_DOWN)
        wait_for(terminal, "Scroll marker 01", present=False)
        terminal.send(FOLLOW)
        wait_for(terminal, "Scroll marker 14")

        settings["ui"] = {"keys": {"global": {
            "pageup": "none",
            "ctrl+b": "transcript.page_up",
            "wheelup": "transcript.page_down",
        }}}
        write_config(config, settings)
        turn(terminal, "/reload")
        wait_for(terminal, "Configuration reloaded")
        terminal.send(PAGE_UP + "draft")
        wait_for(terminal, "> draft")
        assert "Scroll marker 14" in terminal.logfile_read.text()
        terminal.sendcontrol("b")
        wait_for(terminal, "Scroll marker 14", present=False)
        terminal.send(WHEEL_UP)
        wait_for(terminal, "Scroll marker 14")
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0

    write_config(config, local_settings(port))
    with pexpect.spawn(str(BINARY), args, env=env, encoding="utf-8", timeout=12,
                       dimensions=(26, 60)) as terminal:
        terminal.logfile_read = Display(60, 26)
        wait_for(terminal, "Ask a question")
        turn(terminal, "Compare status in a table.")
        wait_for(terminal, "│ OS │ API │ DB │ CI │ UI │ VM │ DNS │ MCP │")
        wait_for(terminal, "│ Read │ First line  │")
        wait_for(terminal, "│      │ Second line │")
        wait_for(terminal, "Ready")
        assert "<br>" not in terminal.logfile_read.text()
        turn(terminal, "Show a long Markdown table.")
        wait_for(terminal, "Metric row 62")
        wait_for(terminal, "Ready")
        terminal.send(PAGE_UP * 3)
        wait_for(terminal, "Metric row 01")
        terminal.send(FOLLOW)
        wait_for(terminal, "Metric row 62")
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0
    print("Terminal scrolled across messages and long Markdown tables, and reloaded keyboard and wheel bindings")


def configurable_markup(root, port):
    folder = root / "markdown-theme"
    folder.mkdir()
    config = folder / "config.lua"
    settings = local_settings(port)
    write_config(config, settings)
    args = ["--config", str(config), "--data-dir", str(folder / "data")]
    env = {key: value for key, value in os.environ.items()
           if not key.startswith("ALSVITH_") and key != "NO_COLOR"}
    env.update(TERM="xterm-256color", COLORTERM="truecolor")

    with pexpect.spawn(str(BINARY), args, env=env, encoding="utf-8", timeout=12,
                       dimensions=(48, 100)) as terminal:
        display = terminal.logfile_read = Display(100, 48)

        def cell_at(text):
            for row, line in enumerate(display.text().splitlines()[1:], 1):
                if text in line:
                    return display.screen.buffer[row][line.index(text)]
            raise AssertionError(text)

        wait_for(terminal, "Ask a question")
        turn(terminal, "Show Markdown styling.")
        wait_for(terminal, "Primary heading")
        wait_for(terminal, "Ready")
        assert cell_at("Primary heading").bold
        assert cell_at("Bold text").bold
        assert "▎  Show Markdown styling." in display.text()
        assert cell_at("▎  Show Markdown styling.").bg == "20242c"

        settings["ui"] = {"presentation": {
            "markdown": {
                "headings": {"levels": {
                    "h1": {"style": {"foreground": "#00AA00", "bold": False, "underline": False}},
                    "h2": {"style": {"foreground": "#DA00AD"}},
                }},
                "code_blocks": {
                    "size": {"columns": 26, "line_spacing": 1},
                    "style": {"background": "#0014AA"},
                    "show_language": False,
                    "line_numbers": True,
                },
                "tables": {"layout": "stacked", "header_style": {"foreground": "#EECB09"}},
                "block_quotes": {"marker": {"text": "» "}},
                "lists": {"bullets": ["+", "·"], "nest_indent": 4},
                "horizontal_rules": {"character": "=", "size": {"columns": 12}},
                "strong": {"bold": False, "underline": True},
                "inline_code": {"foreground": "#EECB09"},
            },
            "user_message": {"size": {"columns": 30}, "rail": {"text": "│ "},
                             "style": {"background": "#0014AA", "foreground": "white"}},
        }}
        write_config(config, settings)
        turn(terminal, "/reload")
        wait_for(terminal, "Configuration reloaded")
        wait_for(terminal, "│  Show Markdown styling.")
        wait_for(terminal, "│ let count = 2;")
        wait_for(terminal, "Field · Build")
        wait_for(terminal, "» Quoted example")
        wait_for(terminal, "+ First bullet")
        wait_for(terminal, "· Second bullet")
        surface = display.text()
        assert any(line.strip() == "============" for line in surface.splitlines())
        primary = cell_at("Primary heading")
        secondary = cell_at("Secondary heading")
        assert primary.fg == "00aa00" and not primary.bold, primary
        assert secondary.fg == "da00ad" and secondary.bold, secondary
        assert cell_at("Bold text").underscore and not cell_at("Bold text").bold
        assert cell_at("inline()").fg == "eecb09"
        assert cell_at("Field · Build").fg == "eecb09"
        assert cell_at("let count").bg == "0014aa"
        assert cell_at("│  Show Markdown styling.").bg == "0014aa"
        code_row = next(i for i, line in enumerate(surface.splitlines()) if "│ let count" in line)
        assert not surface.splitlines()[code_row + 1].strip()
        assert "│ print(count);" in surface.splitlines()[code_row + 2]
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0
    print("Terminal applied scoped Markdown styles and recolored an existing user panel after Lua reload")


def tables_and_clipboard(root, port):
    folder = root / "fenced-and-copy"
    folder.mkdir()
    config = folder / "config.lua"
    settings = local_settings(port)
    write_config(config, settings)
    args = ["--config", str(config), "--data-dir", str(folder / "data")]
    env = {key: value for key, value in os.environ.items() if not key.startswith("ALSVITH_")}
    env["TERM"] = "xterm-256color"

    with pexpect.spawn(str(BINARY), args, env=env, encoding="utf-8", timeout=12,
                       dimensions=(36, 100)) as terminal:
        display = terminal.logfile_read = Display(100, 36)

        def copied_text():
            terminal.expect(r"\x1b\]52;c;([A-Za-z0-9+/=]+)\x1b\\")
            return base64.b64decode(terminal.match.group(1)).decode()

        def right_click(label):
            row, line = next((row, line) for row, line in enumerate(display.text().splitlines())
                             if label in line)
            terminal.send(f"\x1b[<2;{line.index(label) + 1};{row + 1}M")

        wait_for(terminal, "Ask a question")
        turn(terminal, "Show the fenced table and links.")
        wait_for(terminal, "│ Node │ Ready │")
        # The table also says Ready, so read the turn's state from the status row.
        wait_until(
            terminal,
            lambda: any("Ready" in line and "Context" in line for line in display.text().splitlines()),
            "status after the reply",
        )
        screen = display.text()
        assert any(line.strip() == "│ Item │ State │" for line in screen.splitlines()), screen
        assert "╭──────┬───────╮" in screen and "╰──────┴───────╯" in screen
        assert "| --- | --- |" not in screen
        assert "keeps indentation" in screen

        terminal.send("\x1by")
        assert copied_text() == FENCED_REPLY
        wait_for(terminal, "Copied")
        row, line = next((row, line) for row, line in enumerate(display.text().splitlines())
                         if "Copied" in line)
        assert row == 2 and line.index("Copied") > 87, display.text()
        wait_for(terminal, "Copied", present=False)

        right_click("Node │ Ready")
        assert copied_text() == FENCED_REPLY

        right_click("Authentication link")
        assert copied_text() == COPY_URL

        right_click("#done")
        assert copied_text() == COPY_URL

        right_click(BARE_URL)
        assert copied_text() == BARE_URL
        wait_for(terminal, "│ Node │ Ready │")

        settings["ui"] = {"presentation": {"markdown": {"tables": {"border": "minimal"}}}}
        write_config(config, settings)
        turn(terminal, "/reload")
        wait_for(terminal, "Node | Ready")
        assert any(line.strip() == "Node | Ready" for line in display.text().splitlines())

        settings["ui"] = {"presentation": {
            "markdown": {"tables": {"in_markdown_fences": False}},
            "clipboard_toast": {"enabled": False},
        }}
        write_config(config, settings)
        turn(terminal, "/reload")
        wait_for(terminal, "Configuration reloaded")
        wait_for(terminal, "| Node | Ready |")
        terminal.send("\x1by")
        assert copied_text() == FENCED_REPLY
        terminal.send("Keep editing the draft.")
        wait_for(terminal, "> Keep editing the draft.")
        assert "Copied" not in display.text()
        terminal.sendcontrol("u")
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0
    print("Fenced tables rendered by default and the clipboard received exact message and URL text")


def nested_markdown_fences(root, port):
    folder = root / "markdown-example"
    folder.mkdir()
    config = folder / "config.lua"
    settings = local_settings(port)
    write_config(config, settings)
    args = ["--config", str(config), "--data-dir", str(folder / "data")]
    env = {key: value for key, value in os.environ.items() if not key.startswith("ALSVITH_")}
    env["TERM"] = "xterm-256color"

    with pexpect.spawn(str(BINARY), args, env=env, encoding="utf-8", timeout=12,
                       dimensions=(40, 100)) as terminal:
        display = terminal.logfile_read = Display(100, 40)
        wait_for(terminal, "Ask a question")
        turn(terminal, "Show one Markdown example with code and a table.")
        wait_for(terminal, "After the example is ordinary body text.")
        wait_for(terminal, "Ready")
        screen = display.text()
        assert "Example heading" in screen and "# Example heading" not in screen
        assert "• A bullet marker" in screen
        assert "│ Node │ Ready │" in screen and "| --- | --- |" not in screen
        assert "print('Hello, world!')" in screen and "```python" not in screen
        row, line = next((row, line) for row, line in enumerate(screen.splitlines())
                         if "Bold marker" in line)
        assert display.screen.buffer[row][line.index("Bold marker")].bold
        terminal.send("\x1by")
        terminal.expect(r"\x1b\]52;c;([A-Za-z0-9+/=]+)\x1b\\")
        assert base64.b64decode(terminal.match.group(1)).decode() == MARKDOWN_EXAMPLE

        settings["ui"] = {"presentation": {"markdown": {"render_markdown_fences": False}}}
        write_config(config, settings)
        turn(terminal, "/reload")
        wait_for(terminal, "Configuration reloaded")
        wait_for(terminal, "# Example heading")
        wait_for(terminal, "| --- | --- |")
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0
    print("Nested Markdown examples rendered by default and preserved the original clipboard text")
