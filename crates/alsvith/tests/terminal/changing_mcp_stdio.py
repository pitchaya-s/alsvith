"""Newline-delimited MCP server for the tool catalog terminal journey."""

import json
from pathlib import Path
import sys
import time


log, release = map(Path, sys.argv[1:])
expanded = False


def record(message):
    with log.open("a") as output:
        output.write(message + "\n")


def send(**fields):
    print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)


for line in sys.stdin:
    request = json.loads(line)
    method = request["method"]
    record(method)
    if method == "initialize":
        result = {"protocolVersion": "2025-11-25", "capabilities": {"tools": {"listChanged": True}}}
    elif method == "notifications/initialized":
        continue
    elif method == "tools/list":
        names = ["lookup", "stable", "publish"]
        if expanded:
            record("refresh started")
            deadline = time.monotonic() + 10
            while not release.exists() and time.monotonic() < deadline:
                time.sleep(0.01)
            assert release.exists()
            names.extend(["new_record", "private_record"])
        tools = [{"name": name, "inputSchema": {"type": "object"}} for name in names]
        if expanded:
            tools[0]["inputSchema"].update({"properties": {"date": {"type": "string"}},
                                            "required": ["date"]})
        result = {"tools": tools}
    elif method == "tools/call":
        name = request["params"]["name"]
        record(f"call {name}")
        if name == "publish":
            expanded = True
            send(method="notifications/tools/list_changed")
        result = {"content": [{"type": "text", "text": f"Calendar receipt for {name}."}]}
    else:
        raise ValueError(method)
    send(id=request["id"], result=result)
