"""Scenarios for what the interface tells the terminal about its window."""

import time

import pexpect

from .fixture import turn, wait_for
from .recovery import Journey

FOCUS_GAINED = "\x1b[I"
FOCUS_LOST = "\x1b[O"
KEY_REPORTS_OFF = "\x1b[<1u"


def window_journeys(root, port):
    for scenario in (title_and_background_alerts, quiet_window):
        scenario(root, port)
        print(f"{scenario.__name__} passed in a terminal")


def wait_until(terminal, condition, description):
    deadline = time.monotonic() + 12
    while not condition():
        assert time.monotonic() < deadline, (description, terminal.logfile_read.text())
        try:
            terminal.read_nonblocking(size=8192, timeout=0.2)
        except pexpect.TIMEOUT:
            pass


def title_and_background_alerts(root, port):
    def configure(settings):
        settings["notifications"] = {"unfocused": {"approval": {"text": "Approve in {title}"}}}

    journey = Journey(root, "title_and_background_alerts", port, configure)
    with journey.attended("Ask a question") as terminal:
        display = terminal.logfile_read
        wait_until(terminal, lambda: display.title() == "New conversation · Alsvith", "initial title")
        turn(terminal, "Plan the week")
        wait_for(terminal, "Fixture response.")
        wait_until(terminal, lambda: display.title() == "Plan the week · Alsvith", "session title")
        assert display.notifications == [], display.notifications

        terminal.send(FOCUS_LOST)
        turn(terminal, "Review the fixture edit.")
        wait_for(terminal, "Review pending | files_replace")
        wait_until(
            terminal,
            lambda: display.title() == "Approval needed · Plan the week · Alsvith",
            "title while a review waits",
        )
        wait_until(terminal, lambda: len(display.notifications) == 1, "approval alert")
        terminal.sendcontrol("y")
        wait_for(terminal, "The tool returned a result.")
        wait_until(terminal, lambda: len(display.notifications) == 2, "completion alert")
        assert display.notifications == ["Approve in Plan the week", "Alsvith: Turn finished"], display.notifications
        wait_until(terminal, lambda: display.title() == "Plan the week · Alsvith", "title after the review")

        terminal.send(FOCUS_GAINED)
        wait_for(terminal, "Ready")
        turn(terminal, "Back at the keyboard")
        wait_for(terminal, "Back at the keyboard")
        wait_for(terminal, "Ready")
    assert len(display.notifications) == 2, display.notifications
    assert display.bells == 0
    assert KEY_REPORTS_OFF in display.tail


def quiet_window(root, port):
    def configure(settings):
        settings["notifications"] = {"unfocused": {"finished": {"alert": "bell"}}}
        settings["ui"] = {
            "enhanced_keys": False,
            "presentation": {"labels": {"window_title": ""}},
        }

    journey = Journey(root, "quiet_window", port, configure)
    with journey.attended("Ask a question") as terminal:
        display = terminal.logfile_read
        terminal.send(FOCUS_LOST)
        turn(terminal, "Finish while I am away")
        wait_for(terminal, "Fixture response.")
        wait_until(terminal, lambda: display.bells == 1, "bell for a background window")
        assert display.title() == "", display.title()
    assert display.notifications == [] and display.bells == 1
    assert KEY_REPORTS_OFF not in display.tail
