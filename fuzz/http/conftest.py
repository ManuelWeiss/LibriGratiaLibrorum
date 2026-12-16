"""Pytest fixtures: boot the real `lgl-server` against an isolated
temp DB + throwaway collection dirs.

Shape mirrors `crates/server/src/test_library.rs`
(`seed_library_users` + `two_private_collections`): users
admin/alice/bob, alice write on `fuzz-lib` (readonly, seeded
books) + `fuzz-managed` (managed, for uploads), bob read-only.
Never touches the dev DB (`./data`).

Binaries are `target/debug/lgl-server` + `target/debug/lgl`;
`cargo build -p lgl-server -p lgl-cli` is run once per session
when they are missing. The server is booted per test (fresh
login rate limiter + fresh DB per run, so fuzz mutations in
one phase cannot poison the next).
"""

from __future__ import annotations

import json
import os
import socket
import subprocess
import sys
import time
import urllib.request
from dataclasses import dataclass
from pathlib import Path

import pytest

REPO_ROOT = Path(__file__).resolve().parents[2]
SEED = 42
MAX_EXAMPLES = 50
WORKERS = 4

ALICE_PASSWORD = "alice-password-123"
BOB_PASSWORD = "bob-password-123"
ADMIN_PASSWORD = "admin-password-123"


def _free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def _run(cmd: list[str], **kwargs) -> subprocess.CompletedProcess:
    return subprocess.run(
        cmd, capture_output=True, text=True, timeout=120, **kwargs
    )


def _must(cmd: list[str], **kwargs) -> str:
    r = _run(cmd, **kwargs)
    assert r.returncode == 0, f"{cmd}: {r.stdout} {r.stderr}"
    return r.stdout


@pytest.fixture(scope="session")
def binaries() -> dict[str, Path]:
    server = REPO_ROOT / "target" / "debug" / "lgl-server"
    cli = REPO_ROOT / "target" / "debug" / "lgl"
    if not (server.exists() and cli.exists()):
        _must(
            ["cargo", "build", "-p", "lgl-server", "-p", "lgl-cli"],
            cwd=str(REPO_ROOT),
        )
    assert server.exists(), server
    assert cli.exists(), cli
    return {"server": server, "cli": cli}


def _make_epub(out: Path, title: str, creator: str, marker: str) -> None:
    script = REPO_ROOT / "scripts" / "make-epub.py"
    _must([sys.executable, str(script), str(out), title, creator, marker])


def _user_add(cli: Path, data_dir: Path, username: str, password: str, admin: bool) -> None:
    cmd = [
        str(cli), "--data-dir", str(data_dir),
        "user", "add", username,
    ]
    if admin:
        cmd.append("--admin")
    cmd.append("--password-stdin")
    r = subprocess.run(cmd, input=password, capture_output=True, text=True, timeout=60)
    assert r.returncode == 0, f"user add {username}: {r.stdout} {r.stderr}"


def _token_mint(cli: Path, data_dir: Path, username: str, name: str, scopes: str) -> str:
    out = _must(
        [
            str(cli), "--data-dir", str(data_dir),
            "token", "mint", username, "--name", name, "--scopes", scopes,
        ]
    )
    for line in out.splitlines():
        if line.startswith("secret:"):
            return line.split(":", 1)[1].strip()
    raise AssertionError(f"no secret in token mint output: {out!r}")


@dataclass
class LiveServer:
    base_url: str
    alice_secret: str
    bob_secret: str
    admin_secret: str
    proc: subprocess.Popen
    data_dir: Path


def _wait_health(base_url: str, timeout: float = 20.0) -> None:
    deadline = time.time() + timeout
    last: Exception | None = None
    while time.time() < deadline:
        try:
            with urllib.request.urlopen(base_url + "/healthz", timeout=2) as r:
                assert r.status == 200
                return
        except Exception as e:  # noqa: BLE001 - poll loop
            last = e
            time.sleep(0.2)
    raise AssertionError(f"server did not become ready: {last}")


@pytest.fixture
def live_server(tmp_path: Path, binaries: dict[str, Path]) -> LiveServer:
    data_dir = tmp_path / "data"
    lib_ro = tmp_path / "fuzz-lib"
    lib_managed = tmp_path / "fuzz-managed"
    lib_ro.mkdir()
    lib_managed.mkdir()
    _make_epub(lib_ro / "alice-zebra.epub", "Alice Zebra", "Zed Author", "alice-marker")
    _make_epub(lib_ro / "bob-zebra.epub", "Bob Zebra", "Zed Author", "bob-marker")
    _make_epub(lib_ro / "alice-second.epub", "Alice Second", "Zed Author", "second-marker")
    cli = binaries["cli"]
    _user_add(cli, data_dir, "admin", ADMIN_PASSWORD, True)
    _user_add(cli, data_dir, "alice", ALICE_PASSWORD, False)
    _user_add(cli, data_dir, "bob", BOB_PASSWORD, False)
    _must([str(cli), "--data-dir", str(data_dir), "collection-add", str(lib_ro),
           "--name", "fuzz-lib", "--mode", "readonly"])
    _must([str(cli), "--data-dir", str(data_dir), "collection-add", str(lib_managed),
           "--name", "fuzz-managed", "--mode", "managed"])
    _must([str(cli), "--data-dir", str(data_dir), "share", "add",
           "--collection", "fuzz-lib", "--user", "alice", "--level", "write"])
    _must([str(cli), "--data-dir", str(data_dir), "share", "add",
           "--collection", "fuzz-lib", "--user", "bob", "--level", "read"])
    _must([str(cli), "--data-dir", str(data_dir), "share", "add",
           "--collection", "fuzz-managed", "--user", "alice", "--level", "write"])
    _must([str(cli), "--data-dir", str(data_dir), "share", "add",
           "--collection", "fuzz-managed", "--user", "bob", "--level", "read"])
    _must([str(cli), "--data-dir", str(data_dir), "scan", "fuzz-lib"])
    alice_secret = _token_mint(cli, data_dir, "alice", "fuzz-alice", "read,write")
    bob_secret = _token_mint(cli, data_dir, "bob", "fuzz-bob", "read")
    admin_secret = _token_mint(cli, data_dir, "admin", "fuzz-admin", "read,write")
    port = _free_port()
    base_url = f"http://127.0.0.1:{port}"
    env = dict(os.environ, LGL_DATA_DIR=str(data_dir), LGL_BIND_ADDR=f"127.0.0.1:{port}")
    proc = subprocess.Popen(
        [str(binaries["server"])], env=env,
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    try:
        _wait_health(base_url)
        yield LiveServer(base_url, alice_secret, bob_secret, admin_secret, proc, data_dir)
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=5)


def login_cookie(base_url: str, username: str, password: str) -> str:
    body = json.dumps({"username": username, "password": password}).encode()
    req = urllib.request.Request(
        base_url + "/api/v1/auth/login", data=body,
        headers={"Content-Type": "application/json"}, method="POST",
    )
    with urllib.request.urlopen(req, timeout=10) as r:
        set_cookie = r.headers.get("Set-Cookie", "")
        assert r.status == 200, set_cookie
    # `lgl_session=<hex>; HttpOnly; ...`
    cookie = set_cookie.split(";", 1)[0].strip()
    assert cookie.startswith("lgl_session="), set_cookie
    return cookie


def run_schemathesis(
    base_url: str,
    header: str | None,
    report_dir: Path,
    max_examples: int = MAX_EXAMPLES,
    seed: int = SEED,
) -> tuple[int, str]:
    """Run Schemathesis once. Returns (exit code, combined output)."""
    config = REPO_ROOT / "fuzz" / "http" / "schemathesis.toml"
    report_dir.mkdir(parents=True, exist_ok=True)
    ndjson = report_dir / "report.ndjson"
    cmd = [
        "schemathesis", "--config-file", str(config), "run",
        str(REPO_ROOT / "docs" / "openapi.json"),
        "-u", base_url,
        "--seed", str(seed),
        "--max-examples", str(max_examples),
        "--workers", str(WORKERS),
        "--phases", "examples,fuzzing",
        # SSE never terminates: request/response fuzzing cannot
        # exercise it (covered by `sse_*` Rust tests instead).
        "--exclude-path-regex", "/api/v1/events",
        "--report", "ndjson",
        "--report-ndjson-path", str(ndjson),
        # Keep example reuse inside this run only: no `.schemathesis/`
        # state leaks between phases.
        "--generation-database", ":memory:",
    ]
    if header is not None:
        cmd += ["--header", header]
    r = subprocess.run(
        cmd, cwd=str(REPO_ROOT), capture_output=True, text=True, timeout=600
    )
    output = r.stdout + r.stderr
    return r.returncode, output
