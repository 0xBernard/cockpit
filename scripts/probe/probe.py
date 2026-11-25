#!/usr/bin/env python3
"""Capture real CLI stdout/stderr from empty scratch directories.

Linux Landlock denies all filesystem mutations outside the probe scratch directory.
No credentials/config are read by this harness; CLIs may use their native auth.
No HOME/CODEX_HOME overrides, global configuration changes, or services started.
"""
import ctypes
import json
import os
from pathlib import Path
import signal
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
LIBC = ctypes.CDLL(None, use_errno=True)


def restrict_writes(scratch):
    # Landlock ABI 1 write rights, plus REFER (ABI 2) and TRUNCATE (ABI 3).
    abi = LIBC.syscall(444, 0, 0, 1)
    if abi < 1:
        raise RuntimeError('Landlock unavailable: refusing unconfined CLI probes')
    rights = sum(1 << bit for bit in (1, 4, 5, 6, 7, 8, 9, 10, 11, 12))
    if abi >= 2:
        rights |= 1 << 13
    if abi >= 3:
        rights |= 1 << 14
    class Ruleset(ctypes.Structure):
        _fields_ = [('handled_access_fs', ctypes.c_uint64)]
    class PathBeneath(ctypes.Structure):
        _pack_ = 1
        _fields_ = [('allowed_access', ctypes.c_uint64), ('parent_fd', ctypes.c_int32)]
    attr = Ruleset(rights)
    fd = LIBC.syscall(444, ctypes.byref(attr), ctypes.sizeof(attr), 0)
    parent_fd = os.open(scratch, os.O_PATH | os.O_CLOEXEC)
    rule = PathBeneath(rights, parent_fd)
    if fd < 0 or LIBC.syscall(445, fd, 1, ctypes.byref(rule), 0) < 0:
        raise RuntimeError('Cannot configure Landlock')
    if LIBC.prctl(38, 1, 0, 0, 0) != 0 or LIBC.syscall(446, fd, 0) != 0:
        raise RuntimeError('Cannot enforce Landlock')
    os.close(parent_fd)
    os.close(fd)


def capture(provider, name, argv, scratch, timeout=45, stdin=None):
    target = ROOT / 'fixtures' / provider
    target.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    for key in ('XDG_CONFIG_HOME', 'XDG_CACHE_HOME', 'XDG_DATA_HOME', 'XDG_STATE_HOME', 'TMPDIR'):
        directory = scratch / key.lower()
        directory.mkdir(exist_ok=True)
        env[key] = str(directory)
    started = time.monotonic()
    metadata = {'command': argv, 'cwd': str(scratch), 'timeout_seconds': timeout,
                'write_isolation': 'Landlock: only scratch writable', 'stdin': stdin}
    stdout = stderr = b''
    try:
        process = subprocess.Popen(argv, cwd=scratch, env=env, stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                   start_new_session=True, preexec_fn=lambda: restrict_writes(str(scratch)))
        try:
            stdout, stderr = process.communicate(None if stdin is None else stdin.encode(), timeout=timeout)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGTERM)
            try:
                stdout, stderr = process.communicate(timeout=3)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                stdout, stderr = process.communicate()
            metadata['timed_out'] = True
        metadata['exit_code'] = process.returncode
        # Clean up any CLI helper still in this probe's process group.
        try:
            os.killpg(process.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
    except (OSError, subprocess.SubprocessError) as error:
        metadata['launch_error'] = str(error)
    metadata['elapsed_seconds'] = round(time.monotonic() - started, 3)
    extension = 'jsonl' if name in ('json', 'stream-json', 'subagent', 'turn', 'ephemeral-turn', 'standalone-turn') else 'txt'
    (target / f'{name}.stdout.{extension}').write_bytes(stdout)
    (target / f'{name}.stderr.txt').write_bytes(stderr)
    (target / f'{name}.meta.json').write_text(json.dumps(metadata, indent=2) + '\n')
    print(f'{provider}/{name}: {metadata.get("exit_code", metadata.get("launch_error"))}; {len(stdout)} stdout bytes, {len(stderr)} stderr bytes', flush=True)


def main():
    home = os.path.expanduser('~')
    agy = home + '/.local/bin/agy'
    codex = '/opt/node-v22/bin/codex'
    opencode = home + '/.opencode/bin/opencode'
    with tempfile.TemporaryDirectory(dir='/tmp', prefix='cockpit-probe-') as directory:
        scratch = Path(directory)
        probes = [
            ('agy', 'help', [agy, '--help']),
            ('agy', 'json', [agy, '-p', 'Reply with exactly OK', '--output-format', 'json']),
            ('agy', 'stream-json', [agy, '-p', 'Reply with exactly OK', '--output-format', 'stream-json']),
            ('agy', 'subagent', [agy, '-p', "Invoke the 'research' subagent once with Role 'Echo' and Prompt 'Reply with exactly SUBAGENT_OK'. Then reply DONE.", '--output-format', 'stream-json']),
            ('agy', 'models', [agy, 'models']),
            ('agy', 'config', [agy, '-p', '/config', '--output-format', 'json']),
            ('codex', 'version', [codex, '--version']),
            ('codex', 'help', [codex, 'exec', '--help']),
            ('codex', 'resume-help', [codex, 'exec', 'resume', '--help']),
            ('codex', 'turn', [codex, 'exec', '--json', '--skip-git-repo-check', '-C', directory, 'Reply with exactly OK']),
            ('codex', 'ephemeral-turn', [codex, 'exec', '--json', '--ephemeral', '--ignore-user-config', '--ignore-rules', '--skip-git-repo-check', '-c', f'log_dir="{directory}/logs"', '-c', f'sqlite_home="{directory}/state"', '-C', directory, 'Reply with exactly OK']),
            ('opencode', 'version', [opencode, '--version']),
            ('opencode', 'models', [opencode, 'models']),
            ('opencode', 'help', [opencode, 'run', '--format', 'json', '--help']),
            ('opencode', 'turn', [opencode, 'run', '--format', 'json', 'Reply with exactly OK']),
            ('opencode', 'standalone-turn', [opencode, 'run', '--standalone', '--format', 'json', 'Reply with exactly OK']),
            ('opencode', 'stats-help', [opencode, 'stats', '--help']),
            ('ollama', 'tags', ['curl', '-sS', '--max-time', '5', 'http://localhost:11434/api/tags']),
        ]
        for provider, name, argv in probes:
            capture(provider, name, argv, scratch)


if __name__ == '__main__':
    main()
