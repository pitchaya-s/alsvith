"""Scenarios for choosing a color theme while the terminal runs."""

import os
import subprocess

import pexpect

from .fixture import BINARY, Display, local_settings, turn, wait_for, write_config


def theme_journeys(root, port):
    for scenario in (theme_picker, theme_settings_are_checked):
        scenario(root, port)
        print(f"{scenario.__name__} passed in a terminal")


def spawn(folder, settings):
    folder.mkdir()
    config = folder / "config.lua"
    write_config(config, settings)
    env = {key: value for key, value in os.environ.items()
           if not key.startswith("ALSVITH_") and key != "NO_COLOR"}
    env.update(TERM="xterm-256color", COLORTERM="truecolor")
    args = ["--config", str(config), "--data-dir", str(folder / "data")]
    terminal = pexpect.spawn(str(BINARY), args, env=env, encoding="utf-8", timeout=12,
                             dimensions=(40, 110))
    terminal.logfile_read = Display(110, 40)
    return terminal, config


def cell(terminal, text):
    display = terminal.logfile_read
    for row, line in enumerate(display.text().splitlines()):
        if text in line:
            return display.screen.buffer[row][line.index(text)]
    raise AssertionError(f"{text!r} is not on screen\n{display.text()}")


def wait_for_color(terminal, text, color, layer="bg"):
    for _ in range(100):
        try:
            if getattr(cell(terminal, text), layer) == color:
                return
        except AssertionError:
            pass
        try:
            terminal.expect(pexpect.TIMEOUT, timeout=0.05)
        except pexpect.EOF:
            break
    raise AssertionError(f"{text!r} never had {layer} {color}\n{terminal.logfile_read.text()}")


def wait_for_background(terminal, text, color):
    wait_for_color(terminal, text, color)


def theme_picker(root, port):
    terminal, _ = spawn(root / "theme_picker", local_settings(port))
    with terminal:
        wait_for(terminal, "Ask a question")
        terminal.sendcontrol("p")
        wait_for_background(terminal, "Commands", "20242c")
        wait_for_background(terminal, "Search:", "202b38")
        wait_for_background(terminal, "> /sessions", "29443f")
        wait_for_color(terminal, "Search or resume sessions", "eaf8f3", "fg")
        terminal.send("\x1b")
        wait_for(terminal, "Search:", present=False)
        turn(terminal, "Hello themes.")
        wait_for(terminal, "Fixture response.")
        message = "▎  Hello themes."
        wait_for_background(terminal, message, "20242c")

        turn(terminal, "/theme")
        wait_for(terminal, "Color themes")
        wait_for(terminal, "Selected · Soft colors for a dark terminal")
        wait_for(terminal, "Deeper colors for a light terminal")
        wait_for(terminal, "Your terminal's own colors")
        wait_for_color(terminal, "Color themes", "86d4c2", "fg")
        # The highlighted theme shows at once, and Esc keeps the theme in use.
        terminal.send("light")
        wait_for_color(terminal, "Color themes", "00707a", "fg")
        wait_for_background(terminal, "Deeper colors for a light terminal", "d6ebe7")
        terminal.send("\x1b")
        wait_for(terminal, "Color themes", present=False)
        wait_for_background(terminal, message, "20242c")

        turn(terminal, "/theme contrast")
        wait_for_background(terminal, message, "282828")
        terminal.sendcontrol("p")
        wait_for_background(terminal, "> /sessions", "00ffff")
        wait_for_color(terminal, "Search or resume sessions", "000000", "fg")
        terminal.send("\x1b")
        wait_for(terminal, "Search:", present=False)
        turn(terminal, "/theme mono")
        wait_for_background(terminal, message, "default")
        terminal.sendcontrol("p")
        wait_for(terminal, "> /sessions")
        assert cell(terminal, "> /sessions").reverse
        terminal.send("\x1b")
        wait_for(terminal, "Search:", present=False)
        turn(terminal, "/theme nowhere")
        wait_for(terminal, "Unknown theme nowhere. Open /theme to choose one.")
        wait_for_background(terminal, message, "default")

        turn(terminal, "/theme")
        wait_for(terminal, "Selected · No colors")
        terminal.send("From configuration")
        wait_for(terminal, "Use terminal from Lua")
        terminal.send("\r")
        wait_for(terminal, "Color themes", present=False)
        wait_for_background(terminal, message, "20242c")
        terminal.sendcontrol("c")


def theme_settings_are_checked(root, port):
    settings = local_settings(port)
    settings["ui"] = {"theme": "paper", "diff": {
        "command": ["printf", r"%s\n", "@@ -1 +1 @@", "-Paper before", "+Paper after"],
    }}
    settings["themes"] = {"paper": {
        "label": "A theme of my own", "composer_background": "#FFF8E7",
        "danger": "#A32237", "success": "#1D7A3A",
        "diff_added_background": "#D8EFDC", "diff_removed_background": "#F6E3E7",
    }}
    terminal, config = spawn(root / "theme_settings", settings)
    with terminal:
        wait_for(terminal, "Ask a question")
        turn(terminal, "Hello paper.")
        wait_for(terminal, "Fixture response.")
        wait_for_background(terminal, "▎  Hello paper.", "fff8e7")
        terminal.sendcontrol("p")
        wait_for_background(terminal, "> /sessions", "fff8e7")
        terminal.send("\x1b")
        wait_for(terminal, "Search:", present=False)
        turn(terminal, "/diff")
        wait_for_color(terminal, "-Paper before", "a32237", "fg")
        wait_for_color(terminal, "+Paper after", "1d7a3a", "fg")
        wait_for_background(terminal, "-Paper before", "f6e3e7")
        wait_for_background(terminal, "+Paper after", "d8efdc")
        terminal.send("\x1b")
        wait_for(terminal, "-Paper before", present=False)
        turn(terminal, "/theme")
        wait_for(terminal, "Selected · A theme of my own")
        terminal.send("\x1b")
        terminal.sendcontrol("c")

    for themes, reason in [
        ({"paper": {}, "mono": {"accent": "cyan"}}, 'theme "mono" is built in'),
        ({"paper": {"label": "x" * 81}}, "themes.paper.label needs 1 to 80 characters"),
        ({"paper": {"diff_added_background": "#345"}}, "themes.paper.diff_added_background has invalid color"),
    ]:
        settings["themes"] = themes
        write_config(config, settings)
        result = subprocess.run([str(BINARY), "--config", str(config), "config", "check"],
                                capture_output=True, text=True, timeout=10)
        assert result.returncode == 2 and reason in result.stderr, result.stderr
