import http.server
import os
import threading
import time
import json

import pexpect

from .fixture import BINARY, Display, Fixture, turn, wait_for, write_config


def setup(root, port):
    folder = root / "onboarding"
    folder.mkdir()
    config = folder / "config.lua"
    arguments = ["--config", str(config), "--data-dir", str(folder / "data")]
    with pexpect.spawn(str(BINARY), [*arguments, "setup"], encoding="utf-8", timeout=10) as terminal:
        for prompt, answer in [
            (r"Provider \[1\]", "4"),
            ("Model identifier", "test-model"),
            ("Base URL", f"http://127.0.0.1:{port}/v1"),
            ("Context window", "32768"),
            ("Enable tools", "y"),
            ("Credential source", "none"),
            ("Send a small connection test", "y"),
        ]:
            terminal.expect(prompt)
            terminal.sendline(answer)
        terminal.expect("Saved provider settings")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0
    assert config.is_file()
    print("explicit console setup passed")


def first_launch(root, port):
    folder = root / "first-launch"
    folder.mkdir()
    config = folder / "config.lua"
    write_config(config, {"ui": {"onboarding": {
        "provider_order": ["local"], "default_provider": "local",
        "local_endpoint": f"http://127.0.0.1:{port}/v1", "context_window": 24576,
        "prompts": {"choose_provider": "Connect a fixture provider"},
        "providers": {"local": {"label": "Fixture server"}},
    }}})
    original = config.read_text()
    arguments = ["--config", str(config), "--data-dir", str(folder / "data")]
    env = {key: val for key, val in os.environ.items() if not key.startswith("ALSVITH_")}
    env["TERM"] = "xterm-256color"
    with pexpect.spawn(str(BINARY), arguments, encoding="utf-8", timeout=12,
                       dimensions=(27, 92), env=env) as terminal:
        terminal.logfile_read = Display(92, 27)
        wait_for(terminal, "Connect a fixture provider")
        wait_for(terminal, "Fixture server")
        for stage in ("Base URL", "Context window", "Enable tools", "Credential source"):
            terminal.send("\r")
            wait_for(terminal, stage)
        terminal.send("\r")
        wait_for(terminal, "Choose a model")
        terminal.send("catalog alternative")
        wait_for(terminal, "Catalog alternative")
        terminal.send("\r")
        wait_for(terminal, "Send a small connection test")
        terminal.send("\x1b[B\r")
        wait_for(terminal, "Ask a question")
        turn(terminal, "Test the setup from the terminal")
        wait_for(terminal, "Fixture response.")
        time.sleep(0.2)
        terminal.sendcontrol("d")
        terminal.expect(pexpect.EOF)
    assert terminal.exitstatus == 0
    assert Fixture.requests[-1]["model"] == "catalog-model"
    assert config.read_text() == original
    installed = json.loads(config.with_suffix(".connections.json").read_text())
    assert installed["providers"]["local"]["context_window"] == 24576
    print("first launch stayed in the TUI and selected a catalog model")


def add_provider(root, port):
    class ConnectedFixture(Fixture):
        requests = []

    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), ConnectedFixture) as secondary:
        thread = threading.Thread(target=secondary.serve_forever, daemon=True)
        thread.start()
        folder = root / "multiple-providers"
        folder.mkdir()
        config = folder / "config.lua"
        config.write_text(f"""
-- Preserve the original connection and its profile.
local model = "test" .. "-model"
return {{
  providers = {{ ["local"] = {{ kind = "openai_compatible", model = model,
    base_url = "http://127.0.0.1:{port}/v1", context_window = 32768 }} }},
  profiles = {{ general = {{ provider = "local" }} }},
  ui = {{ onboarding = {{
    provider_order = {{ "local" }}, default_provider = "local",
    local_endpoint = "http://127.0.0.1:{secondary.server_port}/v1",
  }} }},
}}
""")
        prior = config.read_text()
        arguments = ["--config", str(config), "--data-dir", str(folder / "data")]
        env = {key: val for key, val in os.environ.items() if not key.startswith("ALSVITH_")}
        env["TERM"] = "xterm-256color"
        with pexpect.spawn(str(BINARY), arguments, encoding="utf-8", timeout=12,
                           dimensions=(29, 100), env=env) as terminal:
            terminal.logfile_read = Display(100, 29)
            wait_for(terminal, "Ask a question")
            turn(terminal, "Keep this transcript on the original connection.")
            wait_for(terminal, "Fixture response.")
            wait_for(terminal, "Ready")

            turn(terminal, "/provider")
            wait_for(terminal, "Connect a provider")
            terminal.send("\r")
            wait_for(terminal, "Choose a model provider")
            terminal.send("\x1b")
            wait_for(terminal, "Provider setup cancelled")
            assert config.read_text() == prior

            turn(terminal, "/provider")
            wait_for(terminal, "Connect a provider")
            for stage in ("Choose a model provider", "Base URL", "Context window",
                          "Enable tools", "Credential source", "Choose a model"):
                terminal.send("\r")
                wait_for(terminal, stage)
            terminal.send("catalog alternative")
            wait_for(terminal, "Catalog alternative")
            terminal.send("\r")
            wait_for(terminal, "Send a small connection test")
            terminal.send("\r")
            wait_for(terminal, "local-2/catalog-model")
            turn(terminal, "Use my second connection.")
            wait_for(terminal, "Fixture response.")
            wait_for(terminal, "Ready")
            request, = ConnectedFixture.requests
            assert request["model"] == "catalog-model"
            assert [msg["content"] for msg in request["messages"] if msg["role"] == "user"] == [
                "Use my second connection.",
            ]

            turn(terminal, "/sessions")
            wait_for(terminal, "Sessions")
            terminal.send("original connection")
            wait_for(terminal, "Search: original connection")
            wait_for(terminal, "Keep this transcript on the original connection.")
            terminal.send("\r")
            wait_for(terminal, "Resumed conversation")
            turn(terminal, "Back on the original model.")
            wait_for(terminal, "Original connection resumed.")
            wait_for(terminal, "Ready")
            assert Fixture.requests[-1]["model"] == "test-model"
            terminal.sendcontrol("d")
            terminal.expect(pexpect.EOF)

        assert terminal.exitstatus == 0
        assert config.read_text() == prior
        saved = json.loads(config.with_suffix(".connections.json").read_text())
        assert saved["profiles"]["local-2"] == "local-2"
        assert saved["providers"]["local-2"]["model"] == "catalog-model"
        secondary.shutdown()
    print("provider picker connected a second endpoint and returned to the original conversation")
