import hashlib
import json
import threading

from .fixture import Fixture, wait_for
from .goals import history, reply, start, stop_supervisor, wait_for_goal
from .recovery import Journey, provider


def artifact_verification(root):
    retry = threading.Event()
    repaired = threading.Event()

    class ArtifactProvider(Fixture):
        requests = []

        def send_chat_reply(self, request):
            content = request["messages"][-1]["content"]
            assert "report.json must satisfy its local JSON Schema" in content
            assert "raw material 932" not in json.dumps(request["messages"])
            assert '"$defs"' not in content
            if "Verification needs more work" in content:
                assert "report.json has a different SHA-256 digest" in content
                assert "report.json does not match its JSON Schema" in content
                assert "handoff/note.md is missing" in content
                retry.set()
                assert repaired.wait(timeout=8)
            reply(self, "verify", "The handoff files are ready to check.")

    with provider(ArtifactProvider) as server:
        journey = Journey(root, "verify-artifacts", server.server_port)
        schema = journey.workspace.parent / "report.schema.json"
        schema.write_text(json.dumps({
            "$defs": {"count": {"type": "integer", "minimum": 1}},
            "type": "object",
            "required": ["attendees"],
            "properties": {"attendees": {"$ref": "#/$defs/count"}},
            "additionalProperties": False,
        }))
        remote = journey.workspace.parent / "remote.schema.json"
        remote.write_text(json.dumps({"$ref": "https://example.invalid/report.json"}))
        report = journey.workspace / "report.json"
        report.write_text('{"attendees":"42","internal":"raw material 932"}')
        archive = journey.workspace / "record.bin"
        archive.write_bytes(b"\x00\x05\xff\x13")
        expected_report = b'{"attendees":42}\n'
        report_digest = hashlib.sha256(expected_report).hexdigest()
        archive_digest = hashlib.sha256(archive.read_bytes()).hexdigest()

        try:
            for extra, reason in [
                (("--check-sha256", "record.bin=invalid"), "64 hexadecimal digits"),
                (("--check-sha256", f".env={archive_digest}"), "within the file policy"),
                (("--check-json", f"report.json={remote}"), "references within the document"),
            ]:
                failed = journey.cli(
                    "goals", "start", "Reject invalid verification inputs",
                    "--acceptance", "Inspect a report", *extra, check=False,
                )
                assert failed.returncode == 2 and reason in failed.stderr, failed.stderr
            assert json.loads(journey.cli("goals", "list", "--json").stdout) == []

            goal = start(
                journey, "Verify the attendee report and record", "The final count is 42.",
                "--check-json", f"report.json={schema}",
                "--check-sha256", f"report.json={report_digest}",
                "--check-sha256", f"record.bin={archive_digest.upper()}",
                "--check", "handoff/note.md=Approved", "--max-turns", "2",
            )
            schema.unlink()
            with journey.tty("queue", "serve") as supervisor:
                wait_for(supervisor, "Queue supervisor ready")
                assert retry.wait(timeout=8), supervisor.logfile_read.text()
                report.write_bytes(expected_report)
                note = journey.workspace / "handoff" / "note.md"
                note.parent.mkdir()
                note.write_text("Approved\n")
                repaired.set()
                completed = wait_for_goal(journey, goal, "completed")
                assert completed["turns"] == 2
                detail = history(journey, goal)[-1]["detail"].splitlines()
                assert detail == [
                    "Verified 4 workspace file checks",
                    f"handoff/note.md · SHA-256 {hashlib.sha256(note.read_bytes()).hexdigest()}",
                    f"record.bin · SHA-256 {archive_digest}",
                    f"report.json · SHA-256 {report_digest}",
                ]
                assert len(ArtifactProvider.requests) == 2
                stop_supervisor(supervisor)
            assert supervisor.exitstatus == 0, supervisor.logfile_read.text()
        finally:
            repaired.set()
            server.shutdown()
    print("Artifact verification caught an invalid JSON shape, digest mismatch, and missing folder before recording exact file evidence")
