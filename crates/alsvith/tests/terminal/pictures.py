"""Scenarios for attaching pictures by dropping their files on the terminal."""

from .fixture import Fixture, turn, wait_for
from .recovery import Journey

PNG = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89"


def picture_journeys(root, port):
    for scenario in (dropped_pictures, dropped_pictures_turned_off):
        scenario(root, port)
        print(f"{scenario.__name__} passed in a terminal")


def paste(terminal, text):
    terminal.send(f"\x1b[200~{text}\x1b[201~")


def dropped_pictures(root, port):
    journey = Journey(root, "dropped_pictures", port)
    shots = journey.workspace / "My Shots"
    shots.mkdir()
    (shots / "chart.png").write_bytes(PNG)
    (journey.workspace / "notes.md").write_text("Sales rose in March.\n")
    with journey.attended("Ask a question") as terminal:
        # A terminal quotes a dropped file's path. The file is attached and named in the draft.
        paste(terminal, f"'{shots / 'chart.png'}' ")
        wait_for(terminal, "Attached (1)  chart.png")
        wait_for(terminal, "My Shots/chart.png")
        turn(terminal, "What does the chart show?")
        wait_for(terminal, "Fixture saw 1 picture(s).")
        wait_for(terminal, "Picture My Shots/chart.png")
        content = Fixture.requests[-1]["messages"][-1]["content"]
        assert content[0]["type"] == "text", content
        assert content[0]["text"].startswith("My Shots/chart.png What does the chart show?"), content
        assert content[1]["image_url"]["url"].startswith("data:image/png;base64,iVBORw0KGgo"), content

        # A pasted path of a file the setting does not list stays text in the prompt.
        terminal.send("Read ")
        paste(terminal, str(journey.workspace / "notes.md"))
        terminal.send("\r")
        wait_for(terminal, "Fixture response.")
        content = Fixture.requests[-1]["messages"][-1]["content"]
        assert content == f"Read {journey.workspace / 'notes.md'}", content


def dropped_pictures_turned_off(root, port):
    def configure(settings):
        settings["ui"] = {"paste": {"attach_extensions": []}}

    journey = Journey(root, "dropped_pictures_turned_off", port, configure)
    (journey.workspace / "chart.png").write_bytes(PNG)
    with journey.attended("Ask a question") as terminal:
        quoted = f"'{journey.workspace / 'chart.png'}'"
        paste(terminal, quoted)
        terminal.send("\r")
        wait_for(terminal, "Fixture response.")
        assert Fixture.requests[-1]["messages"][-1]["content"] == quoted
