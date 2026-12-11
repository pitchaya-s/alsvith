"""Scenarios for writing a draft: file references and line editing keys."""

from .fixture import Fixture, wait_for, wait_until
from .recovery import Journey

ALT = "\x1b"


def composer_journeys(root, port):
    for scenario in (file_references, line_editing_keys, rebound_editing_keys, collapsed_pastes, declared_paste_placeholder):
        scenario(root, port)
        print(f"{scenario.__name__} passed in a terminal")


def file_references(root, port):
    journey = Journey(root, "file_references", port)
    for name in ("src/main.rs", "src/lib.rs", "src/generated.rs", "notes/meeting notes.md"):
        path = journey.workspace / name
        path.parent.mkdir(exist_ok=True)
        path.write_text(f"Text of {name}.\n")
    (journey.workspace / ".gitignore").write_text("src/generated.rs\n")
    with journey.attended("Ask a question") as terminal:
        terminal.send("Compare @sr")
        wait_for(terminal, "src/lib.rs")
        wait_for(terminal, "Tab complete")
        wait_for(terminal, "src/generated.rs", present=False)
        terminal.send("\x1b[B\t")
        wait_for(terminal, "> Compare src/main.rs")
        wait_for(terminal, "Attached (1)  main.rs")
        wait_for(terminal, "src/lib.rs", present=False)

        terminal.send("with @meet")
        wait_for(terminal, "Tab complete")
        terminal.send("\r")
        wait_for(terminal, "Attached (2)  main.rs, meeting notes.md")
        assert not Fixture.requests or "Compare" not in Fixture.requests[-1]["messages"][-1]["content"]

        terminal.send("@src")
        wait_for(terminal, "src/lib.rs")
        terminal.send("\x1b")
        wait_for(terminal, "src/lib.rs", present=False)
        wait_for(terminal, "notes.md @src")
        terminal.sendcontrol("w")
        wait_for(terminal, "@src", present=False)

        terminal.send("\r")
        wait_for(terminal, "Fixture response.")
        sent = Fixture.requests[-1]["messages"][-1]["content"]
        assert sent.startswith("Compare src/main.rs with notes/meeting notes.md"), sent
        for name in ("src/main.rs", "notes/meeting notes.md"):
            assert f'"{name}"\nText of {name}.' in sent, sent
        assert "src/lib.rs" not in sent, sent


def line_editing_keys(root, port):
    with Journey(root, "line_editing_keys", port).attended("Ask a question") as terminal:
        terminal.send("discard this")
        wait_for(terminal, "> discard this")
        terminal.sendcontrol("u")
        wait_for(terminal, "discard this", present=False)

        terminal.send("one two three")
        terminal.send(ALT + "b")
        terminal.send(ALT + "\x7f")
        wait_for(terminal, "> one three")
        terminal.sendcontrol("k")
        wait_for(terminal, "three", present=False)
        terminal.send("four five")
        terminal.sendcontrol("w")
        wait_for(terminal, "five", present=False)
        terminal.sendcontrol("a")
        terminal.send(ALT + "d")
        wait_for(terminal, "one", present=False)
        terminal.send("zero")
        terminal.send(ALT + "f")
        terminal.send(" five")
        # A terminal that reports modified keys sends Shift+Enter this way.
        terminal.send("\x1b[13;2u")
        terminal.send("six\r")
        wait_for(terminal, "Fixture response.")
        assert Fixture.requests[-1]["messages"][-1]["content"].strip() == "zero four five\nsix"


def rebound_editing_keys(root, port):
    def configure(settings):
        settings["ui"] = {
            "input": "vim",
            "keys": {
                "editing": {"ctrl+u": "none", "ctrl+o": "delete_to_line_start"},
                "editing_normal": {"x": "none", "q": "delete_right"},
            },
        }

    with Journey(root, "rebound_editing_keys", port, configure).attended("Ask a question") as terminal:
        terminal.send("keep this")
        terminal.sendcontrol("u")
        terminal.send(" text")
        wait_for(terminal, "> keep this text")
        terminal.sendcontrol("o")
        wait_for(terminal, "keep this text", present=False)

        terminal.send("abc")
        terminal.send("\x1b")
        wait_for(terminal, "Normal mode")
        terminal.send("0xq")
        wait_for(terminal, "> bc")
        terminal.send("ia\r")
        wait_for(terminal, "Fixture response.")
        assert Fixture.requests[-1]["messages"][-1]["content"].strip() == "abc"


def paste(terminal, text):
    terminal.send(f"\x1b[200~{text}\x1b[201~")


def collapsed_pastes(root, port):
    journey = Journey(root, "collapsed_pastes", port)
    log = "\n".join(f"error {number}: disk full" for number in range(1, 13))
    with journey.attended("Ask a question") as terminal:
        terminal.send("Explain ")
        paste(terminal, log)
        wait_for(terminal, "> Explain [Pasted text #1 +12 lines]")
        wait_for(terminal, "error 7: disk full", present=False)
        # A short paste goes in as it is.
        paste(terminal, " and fix\nit")
        terminal.send("\r")
        wait_for(terminal, "Fixture response.")
        assert Fixture.requests[-1]["messages"][-1]["content"] == f"Explain {log} and fix\nit"

        # A deleted placeholder takes its text with it.
        paste(terminal, log)
        wait_for(terminal, "[Pasted text #1 +12 lines]")
        terminal.sendcontrol("u")
        sent = len(Fixture.requests)
        terminal.send("Only this\r")
        wait_until(terminal, lambda: len(Fixture.requests) > sent, "the second prompt")
        assert Fixture.requests[-1]["messages"][-1]["content"] == "Only this"


def declared_paste_placeholder(root, port):
    def configure(settings):
        settings["ui"] = {"paste": {"collapse_lines": 2, "placeholder": "<paste {number}: {lines} lines>"}}

    journey = Journey(root, "declared_paste_placeholder", port, configure)
    with journey.attended("Ask a question") as terminal:
        paste(terminal, "one\ntwo\nthree")
        wait_for(terminal, "> <paste 1: 3 lines>")
        terminal.send("\r")
        wait_for(terminal, "Fixture response.")
        assert Fixture.requests[-1]["messages"][-1]["content"] == "one\ntwo\nthree"
