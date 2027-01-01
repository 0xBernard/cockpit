"""Opt-in subscription canary in a disposable, remote-free project. No scheduled work."""

import argparse
import json
import os
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path

BASE = "def order(ranks):\n    return sorted(ranks, reverse=True)\n"
EXPECTED = BASE.replace("True", "False")
WORKFLOW = """
id = "priority"
title = "Priority direction"
max_auto_repairs = 0
[[steps]]
kind = "skill"
id = "change"
title = "Correct the priority comparison"
sandbox = "workspace_write"
prompt = "Call Read with file_path=priority.py and call Edit with this relative path to change only reverse=True to reverse=False. Use only relative tool paths. If any operation fails report the specific reason. No other changes. The host will verify the file."
timeout_secs = 150
[[steps]]
kind = "check"
id = "verify"
title = "Exact expected source"
command = "printf '%s\\\\n' 'def order(ranks):' '    return sorted(ranks, reverse=False)' | /usr/bin/cmp - priority.py"
max_auto_fix_attempts = 0
[[steps]]
kind = "skill"
id = "review"
title = "Independent review"
fresh_context = true
include_diff = true
sandbox = "read_only"
prompt = "Independently read priority.py using Read. Verify smaller ranks come first and ties remain stable. Report real bugs as MAJOR findings. Return just a JSON object with an empty items array if clean."
output = {file="findings.json",schema="findings"}
timeout_secs = 150
[[steps]]
kind = "count"
id = "clean"
title = "Clean review"
source_step = "review"
file = "findings.json"
max_count = 0
max_auto_fix_attempts = 0
"""


class LocalOnly(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):
        raise RuntimeError("Daemon redirect refused")


def run(root, daemon, cli, model, verify=False):
    home = root / "home"
    src = root / "src"
    data = root / "data"
    src.mkdir()
    flows = home / ".config/cockpit/workflows"
    flows.mkdir(parents=True)
    (flows / "priority.toml").write_text(WORKFLOW)
    config = root / "config.toml"
    config.write_text(
        '[providers.fixture_writer]\ntransport = "codex_guarded"\nenabled = true\nbinary = '
        + json.dumps(str(cli))
        + "\n[daemon]\nlocal_run_capacity = 1\n"
    )
    env = {
        "HOME": str(home),
        "PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_TERMINAL_PROMPT": "0",
        "LANG": "en_US.UTF-8",
    }

    def git(*args):
        return subprocess.check_output(["git", *args], cwd=src, env=env, text=True)

    git("init", "-q", "-b", "main")
    git("config", "user.name", "Local fixture")
    git("config", "user.email", "fixture@example.invalid")
    (src / "priority.py").write_text(BASE)
    git("add", "priority.py")
    git("commit", "-qm", "Seed the comparison")
    assert not git("remote")
    link = home / ".codex/auth.json"
    link.parent.mkdir()
    login = Path(os.environ.get("CODEX_HOME", Path.home() / ".codex")) / "auth.json"
    link.symlink_to(login.resolve(strict=True))
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), LocalOnly())

    def api(route, body=None):
        discovery = json.loads((data / "daemon.json").read_text())
        url = discovery["base_url"]
        assert discovery["pid"] == proc.pid and re.fullmatch(
            r"http://127[.]0[.]0[.]1:[0-9]+", url
        )
        token = (data / "daemon.token").read_text().strip()
        request = urllib.request.Request(
            url + "/api/" + route,
            headers={
                "Authorization": "Bearer " + token,
                "Content-Type": "application/json",
            },
            data=json.dumps(body).encode() if body is not None else None,
        )
        try:
            with opener.open(request, timeout=12) as response:
                return json.load(response)
        except urllib.error.HTTPError as error:
            raise RuntimeError(f"{route} HTTP {error.code}") from error

    def start():
        process = subprocess.Popen(
            [daemon, "--data-dir", data, "--config", config, "--bind", "127.0.0.1:0"],
            cwd=root,
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        for _ in range(100):
            if process.poll() is not None:
                raise RuntimeError("Isolated daemon exited")
            if (data / "daemon.json").exists() and json.loads(
                (data / "daemon.json").read_text()
            )["pid"] == process.pid:
                return process
            time.sleep(0.1)
        process.terminate()
        process.wait(15)
        raise RuntimeError("Daemon startup timed out")

    proc = start()
    try:
        caps = api("capabilities")
        if caps["capabilities"].get("model_policy_v1") is not True:
            raise RuntimeError("Update the worker before running this canary")
        assert caps["capabilities"]["guarded_failure_isolation_v1"] is True
        assert (
            caps["providers"]["fixture_writer"]["supports_guarded_failure_isolation"]
            is True
        )
        ws = api("workspaces", {"name": "Priority canary", "root_path": str(src)})
        if verify:
            proc.terminate()
            proc.wait(20)
            with config.open("a") as f:
                f.write(f'\n[workspaces."{ws["id"]}".review_checks]\n')
                f.write('order = ["/bin/cat", "priority.py"]\n')
            proc = start()
        request = {
            "workspace_id": ws["id"],
            "workflow_id": "priority",
            "workflow_scope": "global",
            "provider_id": "fixture_writer",
            "model_id": model,
            "reasoning_effort": "low",
            "mode": "linked",
            "branch_prefix": "proof",
            "allowed": ["priority.py"],
            "timeout_minutes": 7,
            "items": [
                {
                    "title": "Fix order",
                    "steps": ["Sort smaller ranks first and keep equal ranks stable."],
                }
            ],
        }
        denied = root / "auth-denied"
        expected_failure = "auth" if denied.exists() else "upstream"
        exercise_failure = denied.exists() or (root / "fail-once").exists()
        if exercise_failure:
            request["isolate_guarded_failure"] = True
        preview = api("local-runs/preview", request)
        assert not preview["readiness"], preview["readiness"]
        print(
            "Preview ready",
            [(m["step_id"], m["model_id"]) for m in preview["models"]],
            flush=True,
        )
        body = {
            "request": request,
            "key": "guarded-proof",
            "digest": preview["digest"],
        }
        stack = api("local-runs", body)["id"]
        if exercise_failure:
            for _ in range(60):
                first = api("local-runs/" + stack)
                if first["status"] not in ("running", "scheduled", "queued"):
                    break
                time.sleep(0.5)
            assert first["status"] == "blocked", first["status"]
            assert first["isolated_failure"] == expected_failure
            assert first["items"][0]["status"] == "blocked"
            assert not first["items"][0]["head"]
            assert (
                not git("status", "--porcelain")
                and (src / "priority.py").read_text() == BASE
            )
            assert api("local-runs", body)["id"] == stack
            if expected_failure == "auth":
                child = api("runs/" + first["items"][0]["workflow_run_id"])
                assert "fixture-private-diagnostic" not in json.dumps([first, child])
                assert len(api("local-runs")) == len(api("runs")) == 1
                denied.unlink()
                print("Confirmed isolated HTTP 401. Simulated a fresh fixture login.")
            else:
                print("Confirmed isolated upstream failure after editing.")
            request["branch_prefix"] = "fresh"
            retry = api("local-runs/preview", request)
            assert not retry["readiness"] and retry["base"] == preview["base"]
            assert retry["branches"] != preview["branches"]
            body = {"request": request, "key": "fresh-proof", "digest": retry["digest"]}
            second = api("local-runs", body)["id"]
            assert second != stack
            stack = second
        last = None
        for _ in range(435):
            record = api("local-runs/" + stack)
            item = record["items"][0]
            child = item.get("workflow_run_id")
            detail = api("runs/" + child) if child else {}
            current = (
                record["status"],
                [(s["step_id"], s["status"]) for s in detail.get("steps", [])],
            )
            if current != last:
                print(current, flush=True)
                last = current
            if (
                record["status"] not in ("queued", "running", "scheduled")
                or detail.get("status") == "awaiting_decision"
            ):
                break
            time.sleep(1)
        with sqlite3.connect(f"file:{data}/cockpit.db?mode=ro", uri=True) as db:
            calls = list(
                db.execute(
                    """SELECT s.step_id, t.tool_name, t.is_error
                FROM tool_invocations t JOIN workflow_step_runs s
                ON s.assistant_message_id = t.message_id WHERE s.run_id = ? ORDER BY t.started_at""",
                    (child,),
                )
            )
            print("Tools", calls, flush=True)
        if record["status"] != "completed":
            print("Status", record["reason"][:180], flush=True)
            for step in detail.get("steps", []):
                if step["status"] == "failed":
                    print(
                        step["step_id"],
                        str(step.get("check_output", ""))[:240],
                        flush=True,
                    )
            raise RuntimeError("Canary incomplete. No automatic retry.")
        assert ("change", "Edit", 0) in calls and ("change", "Read", 0) in calls
        assert ("review", "Read", 0) in calls
        if verify:
            assert ("review", "Verify", 0) in calls
        assert item["status"] == "verified" and item["checks_passed"] == 1
        assert len(detail["steps"]) == 4 and all(
            s["status"] == "completed" for s in detail["steps"]
        )
        assert git("show", item["head"] + ":priority.py") == EXPECTED
        assert git("rev-parse", item["head"] + "^") == git("rev-parse", "HEAD")
        assert not git("remote") and not git("status", "--porcelain")
        proc.terminate()
        proc.wait(20)
        proc = start()
        assert api("local-runs", body)["id"] == stack
        assert (
            len(api("local-runs")) == len(api("runs")) == (2 if exercise_failure else 1)
        )
        print(
            "Verified commit",
            item["head"],
            "and recovered the same stack after daemon restart.",
        )
    finally:
        proc.terminate()
        proc.wait(20)
        link.unlink(missing_ok=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--subscription", action="store_true")
    mode.add_argument("--fixture", action="store_true")
    parser.add_argument("--model")
    failures = parser.add_mutually_exclusive_group()
    failures.add_argument(
        "--fail-once",
        action="store_true",
        help="Fixture only. Exercise a transient failure after editing.",
    )
    failures.add_argument(
        "--auth-once",
        action="store_true",
        help="Fixture only. Exercise HTTP 401 before a turn and simulate sign-in.",
    )
    parser.add_argument("--daemon", type=Path, required=True)
    args = parser.parse_args()
    if (args.fail_once or args.auth_once) and not args.fixture:
        parser.error("Use --fail-once or --auth-once only with --fixture")
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="cockpit-canary-") as tmp:
        root = Path(tmp).resolve()
        if args.fixture:
            if args.fail_once:
                (root / "fail-once").touch()
            if args.auth_once:
                (root / "auth-denied").touch()
            cli = root / "test-codex"
            fixture = Path(__file__).with_name("guarded-fixture.py").read_text()
            cli.write_text(f"#!{sys.executable} -I\n" + fixture)
            cli.chmod(0o700)
            (root / "auth.json").write_text("fixture")
            os.environ["CODEX_HOME"] = str(root)
        else:
            if not args.model or not shutil.which("codex"):
                parser.error(
                    "Provide --model and install Codex for the subscription test"
                )
            cli = Path(shutil.which("codex")).resolve()
        run(root, args.daemon.resolve(strict=True), cli, args.model or "fixture",
            verify=args.fixture and sys.platform == "darwin")
