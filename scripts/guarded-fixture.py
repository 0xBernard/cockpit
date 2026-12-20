"""Deterministic Codex app-server stand-in for guarded-canary.py --fixture."""

import json
import os
import sys
from pathlib import Path


def read():
    return json.loads(sys.stdin.readline())


def send(**kwargs):
    print(json.dumps(kwargs), flush=True)


def expect(method, number):
    frame = read()
    assert frame["method"] == method and frame.get("id") == number
    return frame["params"]


def tool(name, success=True, **arguments):
    key = next(keys)
    send(
        id=key,
        method="item/tool/call",
        params={"callId": str(key), "tool": name, "arguments": arguments, **turn},
    )
    frame = read()
    assert frame["id"] == key and frame["result"]["success"] == success
    return frame["result"]["contentItems"][0]["text"]


if "--version" in sys.argv:
    print("codex-cli 0.177.3")
    sys.exit()

assert sys.argv[1] == "app-server"
assert all(name in sys.argv for name in ("unified_exec", "shell_tool", "multi_agent"))
assert not any(
    name in os.environ
    for name in (
        "OPENAI_API_KEY",
        "CODEX_API_KEY",
        "COCKPIT_RUN_DIR",
        "EXAMPLE_SERVICE_TOKEN_FILE",
    )
)
assert not list(Path.cwd().iterdir())
assert (Path(os.environ["CODEX_HOME"]) / "auth.json").read_text() == "fixture"
expect("initialize", 1)
send(id=1, result={})
expect("initialized", None)
expect("account/read", 2)
send(id=2, result={"account": {"type": "chatgpt"}})
thread = expect("thread/start", 3)
assert thread["environments"] == [] and thread["ephemeral"]
assert thread["approvalPolicy"] == "never" and thread["sandbox"] == "read-only"
assert thread["allowProviderModelFallback"] is False
if Path(__file__).with_name("auth-denied").exists():
    # A locally present login can still be rejected by the service. Keep
    # refusing until the test driver explicitly simulates a fresh login.
    send(
        id=3,
        error={
            "code": -32603,
            "message": "fixture-private-diagnostic",
            "data": {"httpStatusCode": 401},
        },
    )
    sys.exit()
names = {s["name"] for s in thread["dynamicTools"]}
send(
    id=3,
    result={
        "thread": {"id": "t"},
        "model": thread["model"],
        "modelProvider": "openai",
        "cwd": str(Path.cwd()),
        "sandbox": {"type": "readOnly", "networkAccess": False},
        "approvalPolicy": "never",
    },
)
start = expect("turn/start", 4)
assert start["threadId"] == "t" and start["environments"] == []
send(id=4, result={"turn": {"id": "v"}})
keys = iter(range(10, 20))
turn = {"threadId": "t", "turnId": "v"}
path = "priority.py"
if "Edit" in names:
    assert names == {"Read", "Edit", "Write", "Grep", "Glob"}
    assert "reverse=True" in tool("Read", file_path=path)
    tool("Write", False, file_path="outside.txt", content="out of scope")
    tool("Edit", file_path=path, old_string="reverse=True", new_string="reverse=False")
    # Optional failure after a real scoped write. Keep the dirty checkout for
    # inspection, then require an entirely new attempt from the original base.
    marker = Path(__file__).with_name("fail-once")
    if marker.exists():
        marker.unlink()
        send(
            method="error",
            params=dict(**turn, willRetry=False, error={"message": "fixture"}),
        )
        send(
            method="turn/completed",
            params={
                "threadId": "t",
                "turn": {
                    "id": "v",
                    "status": "failed",
                    "error": {"codexErrorInfo": "serverOverloaded"},
                },
            },
        )
        sys.exit()
    send(
        method="error",
        params=dict(**turn, willRetry=True, error={"message": "fixture reconnect"}),
    )
    text = "Updated the comparison."
else:
    if sys.platform == "darwin":
        assert "reverse=False" in tool("Verify", check="order")
        names.remove("Verify")
    assert names == {"Read", "Grep", "Glob"}
    assert "reverse=False" in tool("Read", file_path=path)
    text = '{"items":[]}'
send(
    method="item/completed",
    params=dict(
        item={"type": "agentMessage", "phase": "final_answer", "text": text}, **turn
    ),
)
send(
    method="turn/completed",
    params={"threadId": "t", "turn": {"id": "v", "status": "completed"}},
)
