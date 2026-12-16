"""Schemathesis over the live `lgl-server` (docs/openapi.json).

Each test boots a fresh server (see conftest), runs
`schemathesis run` with seed 42 and `--max-examples 50` under
the default checks (`status_code_conformance`,
`response_schema_conformance`, `not_a_server_error`, …) plus
the per-operation allowances in `schemathesis.toml`
(ST202 400/422 for plan-intended rejections). Any 500, panic,
or response-schema drift fails the run nonzero.

Auth: alice + bob authenticated phases (bearer tokens minted
via `lgl token`, plus one session-cookie phase for the
session-only token endpoints), one unauthenticated phase.
Admin is exercised via its own bearer token (admin endpoints
would otherwise 403 before validation as alice/bob).
"""

from __future__ import annotations

from pathlib import Path

from conftest import (
    ALICE_PASSWORD,
    LiveServer,
    login_cookie,
    run_schemathesis,
)


def _assert_clean(output: str, code: int) -> None:
    assert code == 0, f"schemathesis exit {code}:\n{output[-8000:]}"


def test_alice_bearer(live_server: LiveServer, tmp_path: Path) -> None:
    code, out = run_schemathesis(
        live_server.base_url,
        f"Authorization: Bearer {live_server.alice_secret}",
        tmp_path / "alice-bearer",
    )
    _assert_clean(out, code)


def test_bob_bearer(live_server: LiveServer, tmp_path: Path) -> None:
    code, out = run_schemathesis(
        live_server.base_url,
        f"Authorization: Bearer {live_server.bob_secret}",
        tmp_path / "bob-bearer",
    )
    _assert_clean(out, code)


def test_alice_cookie(live_server: LiveServer, tmp_path: Path) -> None:
    cookie = login_cookie(live_server.base_url, "alice", ALICE_PASSWORD)
    code, out = run_schemathesis(
        live_server.base_url, f"Cookie: {cookie}", tmp_path / "alice-cookie"
    )
    _assert_clean(out, code)


def test_admin_bearer(live_server: LiveServer, tmp_path: Path) -> None:
    code, out = run_schemathesis(
        live_server.base_url,
        f"Authorization: Bearer {live_server.admin_secret}",
        tmp_path / "admin-bearer",
    )
    _assert_clean(out, code)


def test_unauthenticated(live_server: LiveServer, tmp_path: Path) -> None:
    code, out = run_schemathesis(
        live_server.base_url, None, tmp_path / "unauthenticated"
    )
    _assert_clean(out, code)
