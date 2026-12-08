import http.server
import json
import os
import subprocess
import threading

import pexpect

from .fixture import BINARY, Display, Fixture, local_settings, turn, wait_for, write_config


KEY = "fixture-reasoning-key"
SUMMARY = "Compared the two routes with the sample map."
ANSWER = "The northern route is shorter."


class SummaryProvider(Fixture):
    requests = []
    release = threading.Event()

    def send_responses_reply(self, request):
        summary = {
            "type": "reasoning",
            "summary": [{
                "type": "summary_text",
                "text": f"{SUMMARY} {KEY}",
            }],
            "content": [{"type": "reasoning_text", "text": "Unrequested private reasoning."}],
        }
        message = {"type": "message", "content": [{"type": "output_text", "text": ANSWER}]}
        response = {"object": "response", "status": "completed", "output": [summary, message]}
        if request["input"][-1].get("content") == "Compare the routes.":
            deltas = [f"{SUMMARY} fixture-reas", "oning-key"]
            events = [
                {
                    "type": "response.reasoning_summary_text.delta",
                    "output_index": 0,
                    "summary_index": 0,
                    "delta": text,
                }
                for text in deltas
            ]
            events.append({"type": "response.completed", "response": response})
            data = [f"data: {json.dumps(event)}\n\n".encode() for event in events]
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(sum(map(len, data))))
            self.end_headers()
            self.wfile.write(data[0])
            self.wfile.flush()
            if self.release.wait(timeout=8):
                self.wfile.write(b"".join(data[1:]))
        else:
            message["content"][0]["text"] = '{"route":"north"}'
            self.send("application/json", json.dumps(response).encode())


def reasoning_summaries(root):
    folder = root / "reasoning-summaries"
    folder.mkdir()
    config = folder / "config.lua"
    schema = folder / "route.json"
    schema.write_text('{"type":"object","required":["route"],"properties":{"route":{"type":"string"}}}')
    args = ["--config", str(config), "--data-dir", str(folder / "data")]
    env = {key: value for key, value in os.environ.items() if not key.startswith("ALSVITH_")}
    env.update(TERM="xterm-256color", ALSVITH_TEST_REASONING_KEY=KEY)

    def cli(*command):
        return subprocess.run([BINARY, *args, *command], env=env, capture_output=True,
                              text=True, check=True, timeout=10).stdout

    def terminal():
        process = pexpect.spawn(str(BINARY), args, encoding="utf-8", timeout=12,
                                dimensions=(32, 110), env=env)
        process.logfile_read = Display(110, 32)
        return process

    SummaryProvider.requests.clear()
    SummaryProvider.release.clear()
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), SummaryProvider) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        settings = local_settings(server.server_port, model="gpt-6-luna")
        settings["providers"]["local"].update(
            kind="openai_responses", credential="env:ALSVITH_TEST_REASONING_KEY",
            reasoning_summary="auto",
        )
        settings["ui"] = {"presentation": {"reasoning": {"expanded": True}}}
        write_config(config, settings)
        with terminal() as session:
            wait_for(session, "Ask a question")
            turn(session, "Compare the routes.")
            try:
                wait_for(session, SUMMARY)
                assert ANSWER not in session.logfile_read.text()
            finally:
                SummaryProvider.release.set()
            wait_for(session, ANSWER)
            wait_for(session, "[redacted]")
            wait_for(session, "Ready")
            assert KEY not in session.logfile_read.text()
            assert "Unrequested private reasoning" not in session.logfile_read.text()
            session_id = cli("sessions", "list").split()[0]
            session.sendcontrol("d")
            session.expect(pexpect.EOF)
        assert session.exitstatus == 0

        settings["ui"]["presentation"]["reasoning"]["expanded"] = False
        write_config(config, settings)
        with terminal() as session:
            wait_for(session, "Ask a question")
            turn(session, f"/resume {session_id}")
            wait_for(session, "[+] Reasoning summary")
            assert SUMMARY not in session.logfile_read.text()
            session.send("\x00\r")  # Ctrl+Space focuses the transcript, Enter expands it.
            wait_for(session, f"{SUMMARY} [redacted]")
            session.send("\x00")
            settings["ui"]["presentation"]["reasoning"]["enabled"] = False
            write_config(config, settings)
            turn(session, "/reload")
            wait_for(session, "Configuration reloaded")
            wait_for(session, "Reasoning summary", present=False)
            assert ANSWER in session.logfile_read.text()
            session.sendcontrol("d")
            session.expect(pexpect.EOF)
        assert session.exitstatus == 0

        result = cli("run", "--resume", session_id, "--output-schema", str(schema),
                     "Return the selected route as JSON.")
        assert json.loads(result) == {"route": "north"}
        initial, followup = SummaryProvider.requests
        assert initial["reasoning"] == followup["reasoning"] == {"summary": "auto"}
        assert ANSWER in json.dumps(followup["input"])
        assert SUMMARY not in json.dumps(followup["input"])
    print("Reasoning summaries streamed before the answer, survived reopening, and stayed out of the next prompt")
