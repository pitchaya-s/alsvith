"""Scenarios for searching the web through a configured search service."""

from .fixture import Fixture, turn, wait_for
from .recovery import Journey


def search_journeys(root, port):
    for scenario in (reviewed_search, search_unconfigured):
        scenario(root, port)
        print(f"{scenario.__name__} passed in a terminal")


def reviewed_search(root, port):
    def configure(settings):
        settings["web_search"] = {"provider": "searxng", "endpoint": f"http://127.0.0.1:{port}/search"}

    journey = Journey(root, "reviewed_search", port, configure)
    with journey.attended("Ask a question") as terminal:
        searches = len(Fixture.searches)
        turn(terminal, "Search for the release notes.")
        # A search is a public fetch, so the shipped policy asks first and names the query.
        wait_for(terminal, "Review pending | web_search")
        wait_for(terminal, "SearXNG search: alsvith release notes")
        wait_for(terminal, "The destination receives the address or search query shown here.")
        assert len(Fixture.searches) == searches
        terminal.sendcontrol("y")
        wait_for(terminal, "The search found the notes.")
        assert Fixture.searches[searches:] == ["/search?q=alsvith+release+notes&format=json"]
        tools = [tool["function"]["name"] for tool in Fixture.requests[-1]["tools"]]
        assert "web_search" in tools, tools


def search_unconfigured(root, port):
    journey = Journey(root, "search_unconfigured", port)
    with journey.attended("Ask a question") as terminal:
        turn(terminal, "Hello without search.")
        wait_for(terminal, "Fixture response.")
        tools = [tool["function"]["name"] for tool in Fixture.requests[-1]["tools"]]
        assert "web_search" not in tools, tools
    shown = journey.cli("tools", "show", "web_search").stdout
    assert "set web_search.provider to choose a search service" in shown, shown
