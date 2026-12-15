# Configuration

TOML file + `LGL_` env overrides. See `config.example.toml`.

| Key | Default | Notes |
| --- | --- | --- |
| `bind_addr` | `127.0.0.1:8080` | Loopback. Expose explicitly via reverse proxy / Docker `-p`. |
| `data_dir` | `./data` | Holds `db.sqlite`, `cache/`, `plugins/`, `logs/`. |
| `base_url` | none | Required when `trusted_proxies` is set; used for OPDS links/redirects, and as the reader origin's `frame-ancestors` (set it to the app origin when serving app and reader from distinct hosts). Unset/invalid falls back to `'self'` (documented same-config case). |
| `reader_base_url` | none | Isolated reader origin (Phase 4). No app cookies there; served via Host-header routing on the single listener (see `crates/server/src/reader_origin.rs`). |
| `allowed_roots` | `[]` | Roots under which non-admins may create private collections. |
| `trusted_proxies` | `[]` | Empty = trust no `X-Forwarded-*`/identity headers. |
| `https_enforced` | `true` | HSTS + Secure cookies when serving HTTPS. |
| `allow_basic_over_http_lan` | `false` | DANGER: Basic-over-HTTP, LAN dev only; requires `https_enforced=false`. |
| `max_upload_bytes` | `524288000` (500 MiB) | Single-file upload cap; over-cap is 413 `payload_too_large`. Must be `> 0` and `≤ 2 GB` (formats hard cap). |
| `uploads_collection` | none | Managed collection **name** receiving uploads + watched imports. Unset = first writable managed (alphabetical by name) for uploads, first managed by name for watched. |
| `watched_dir` | none (off) | Drop-folder polled for stable new files into the uploads destination via the quarantine path. |
| `watched_delete_on_import` | `false` | Delete watched sources after a successful import/dedupe only (default is copy, never move). |
| `watched_poll_secs` | `60` | Watched poll interval (1 min per plan §12; lower for tests). Must be `> 0`. |

Validation (fail fast at startup): `trusted_proxies` without `base_url` is an
error; `allow_basic_over_http_lan` with `https_enforced=true` is an error;
`max_upload_bytes` zero or over 2 GB is an error; `watched_poll_secs` zero is
an error.

Validate without starting: `lgl-server --config config.toml --check-config`.
