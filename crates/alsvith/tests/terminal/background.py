import json
import os
import signal
import subprocess
import time

import pexpect

from .fixture import BINARY, Display, Fixture, local_settings, wait_for, write_config


def wait_for_value(read):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        result = read()
        if result:
            return result
        time.sleep(0.05)
    raise AssertionError("background request did not reach its expected state")


def supervised_queue(root, port):
    for stop_mode in ("interrupt", "crash"):
        folder = root / f"supervisor-{stop_mode}"
        folder.mkdir()
        config = folder / "config.lua"
        settings = local_settings(port, tool_mode="compatible")
        settings["execution"] = {"concurrent_turns": 1}
        settings["profiles"]["general"]["tools"] = {"default": "off", "include": ["files_read", "files_replace"]}
        write_config(config, settings)
        workspace = folder / "workspace"
        workspace.mkdir()
        document = workspace / "fixture.md"
        document.write_text("Before review.\n")
        arguments = ["--config", str(config), "--data-dir", str(folder / "data"),
                     "--workspace", str(workspace)]
        env = {key: val for key, val in os.environ.items() if not key.startswith("ALSVITH_")}
        env["TERM"] = "xterm-256color"

        def cli(*args):
            result = subprocess.run([BINARY, *arguments, *args], env=env, text=True,
                                    check=True, capture_output=True, timeout=8)
            return result.stdout

        def start():
            terminal = pexpect.spawn(str(BINARY), [*arguments, "queue", "serve"],
                                     encoding="utf-8", timeout=12, dimensions=(24, 112), env=env)
            terminal.logfile_read = Display(112, 24)
            return terminal

        def receipt(request):
            return json.loads(cli("queue", "show", request["request_id"], "--json"))

        def reviews(session):
            return json.loads(cli("review", "list", session, "--json"))

        front = json.loads(cli("run", "--enqueue", "--json", "Keep this on-demand request at the head."))
        session = front["session_id"]
        queued = json.loads(cli("run", "--resume", session, "--background", "--json",
                                "Review the fixture edit."))
        assert queued["scheduling"] == "background"
        count = len(Fixture.requests)
        with start() as owner:
            wait_for(owner, "Queue supervisor ready")
            duplicate = subprocess.run([BINARY, *arguments, "queue", "serve"], env=env, text=True,
                                       capture_output=True, timeout=3)
            assert duplicate.returncode == 2 and "already active" in duplicate.stderr
            time.sleep(0.5)
            assert len(Fixture.requests) == count
            assert receipt(front)["status"] == "queued"
            assert receipt(queued)["status"] == "queued"
            cli("queue", "run", session, "--json")
            review = wait_for_value(lambda: reviews(session))[0]
            assert review["request_id"] == queued["request_id"]
            assert document.read_text() == "Before review.\n"
            assert receipt(front)["status"] == "completed"

            if stop_mode == "interrupt":
                cli("review", "approve", review["review"]["id"])
                wait_for_value(lambda: receipt(queued)["status"] == "completed")
                assert document.read_text() == "Changed under review.\n"
                document.write_text("Before review.\n")
                queued = json.loads(cli("run", "--resume", session, "--background", "--json",
                                        "Review the fixture edit."))
                wait_for_value(lambda: reviews(session))

            followup = json.loads(cli("run", "--background", "--json", "Check the schedule after restart."))
            same_session = json.loads(cli("run", "--resume", session, "--background", "--json",
                                          "Continue the original agenda after restart."))
            assert receipt(followup)["status"] == "queued"
            if stop_mode == "interrupt":
                owner.sendcontrol("c")
            else:
                os.kill(owner.pid, signal.SIGKILL)
            owner.expect(pexpect.EOF)

        if stop_mode == "interrupt":
            assert owner.exitstatus == 0
            assert receipt(queued)["status"] == "cancelled"
        else:
            assert owner.signalstatus == signal.SIGKILL
            assert receipt(queued)["status"] == "interrupted"
        assert not reviews(session)
        assert document.read_text() == "Before review.\n"
        assert receipt(followup)["status"] == "queued"
        assert receipt(same_session)["status"] == "queued"
        with start() as restarted:
            wait_for(restarted, "Queue supervisor ready")
            wait_for_value(lambda: receipt(followup)["status"] == "completed")
            wait_for_value(lambda: receipt(same_session)["status"] == "completed")
            assert Fixture.requests[-1]["messages"][-1]["content"] == "Continue the original agenda after restart."
            assert receipt(queued)["status"] == ("cancelled" if stop_mode == "interrupt" else "interrupted")
            restarted.sendcontrol("c")
            restarted.expect(pexpect.EOF)
        assert restarted.exitstatus == 0
    print("background supervisor respected FIFO and separate reviews and recovered queued work after shutdown and crash")
