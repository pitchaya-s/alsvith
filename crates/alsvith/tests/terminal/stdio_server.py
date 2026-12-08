import json
import os
from pathlib import Path
import subprocess
import sys
import time


def main():
    logfile, marker = sys.argv[1:]

    def log(**data):
        with open(logfile, "a", encoding="utf-8") as output:
            output.write(json.dumps({"pid": os.getpid(), **data}) + "\n")

    def reply(identifier, result):
        print(json.dumps({"jsonrpc": "2.0", "id": identifier, "result": result}), flush=True)

    helper = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(45)"],
                              stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                              stderr=subprocess.DEVNULL)
    log(method="started", helper=helper.pid, cwd=str(Path.cwd()), marker=marker,
        environment=(os.environ.get("MCP_MODE") == "test"
                     and os.environ.get("MCP_TEST_PASS") == "pass-through"
                     and os.environ.get("MCP_TOKEN") == "fixture-credential"
                     and "MCP_TEST_HIDDEN" not in os.environ))
    if marker == "stall":
        time.sleep(45)
        return

    initialized = False
    delayed = None
    for line in sys.stdin:
        request = json.loads(line)
        method = request.get("method")
        identifier = request.get("id")
        log(method=method or "response", request=identifier)
        if method == "initialize":
            reply(identifier, {"protocolVersion": "2025-03-26", "capabilities": {"tools": {}},
                               "serverInfo": {"name": "pty-fixture", "version": "test"}})
        elif method == "notifications/initialized":
            initialized = True
            print('{"jsonrpc":"2.0","id":1,"method":"ping"}', flush=True)
        elif method == "tools/list":
            assert initialized
            reply(identifier, {"tools": [
                {"name": name, "inputSchema": {"type": "object", "required": ["query"],
                                              "properties": {"query": {"type": "string"}}}}
                for name in ("lookup", "ignored")
            ]})
        elif method == "tools/call":
            assert request["params"]["name"] == "lookup"
            if request["params"]["arguments"]["query"] == "slow":
                delayed = identifier
            else:
                reply(identifier, {"content": [{"type": "text", "text": "Local MCP receipt."}]})
        elif method == "notifications/cancelled":
            assert request["params"]["requestId"] == delayed
            reply(delayed, {"content": [{"type": "text", "text": "Late local MCP reply."}]})
            delayed = None
        elif method is None:
            assert identifier == 1 and request.get("result") == {}
        else:
            raise AssertionError(method)


if __name__ == "__main__":
    main()
