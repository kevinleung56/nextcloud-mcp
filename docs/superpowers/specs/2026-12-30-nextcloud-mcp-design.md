# nextcloud-mcp: lean Rust Nextcloud MCP server — design

**Date:** 2026-12-30
**Status:** approved in conversation (lean scope + MIT license)

## Intent

A small, self-hosted MCP server that lets OpenCode (local, stdio) list, read,
write, upload, create folders in, and delete files in a Nextcloud account over
WebDAV. It replaces the need for a third-party Nextcloud app or a heavyweight
Python server for the common "upload files from OpenCode" job.

## Goals

- Single native Rust binary `nextcloud-mcp`, MCP over stdio, no listening port.
- Authenticate to Nextcloud with an app password from environment variables.
- Five Files-only tools with fail-closed write semantics.
- Optional `NEXTCLOUD_ROOT` prefix that confines every operation to a subfolder.
- Unit tests plus an ignored live smoke test; MIT license; GitHub Actions CI
  and tagged release binaries.

## Non-goals (v1)

- HTTP/Streamable-HTTP transport, OAuth, multi-user, browser sign-in.
- Nextcloud apps other than Files (Notes, Calendar, Contacts, Deck, Talk, Mail…).
- System-tag exclusions, semantic search.
- Chunked uploads or files above the configured write cap.

## Constraints

- Rust edition 2024; crates: `rmcp` 3.17 (stdio + macros), `tokio` 1.x,
  `reqwest` 0.13 with rustls (no OpenSSL), `quick-xml` 0.43, `serde`/`serde_json`,
  `base64` 0.23, `tracing` + `tracing-subscriber` (stderr), `anyhow`.
- Environment variables: `NEXTCLOUD_HOST` (required, e.g.
  `https://cloud.example.com`), `NEXTCLOUD_USER` (required), `NEXTCLOUD_PASSWORD`
  (required, app password), `NEXTCLOUD_ROOT` (optional folder prefix, e.g. `AI`).
- Nextcloud WebDAV base: `{HOST}/remote.php/dav/files/{percent-encoded-user}/{path}`.
- Limits: read at most 5 MiB, write at most 50 MiB (in-memory single request).
- Tool failures return MCP tool-level errors (`CallToolResult::error`) with
  concise messages; never include credentials or raw URLs.
- Logs go to stderr only; stdout is the JSON-RPC channel.
- License MIT.

## Approaches considered

1. **MCP for Cloud** (native Nextcloud PHP app) — best OAuth/per-user UX, but
   third-party PHP inside Nextcloud, young, no independent review. Rejected as
   the primary server here.
2. **nextcloud-mcp-server** (Python, 110+ tools) — mature, but adds a Python uv
   or container runtime and far more surface than needed for OpenCode uploads.
   Rejected as primary; kept as fallback.
3. **Lean Rust stdio server (chosen)** — smallest trusted computing base,
   no network listener, mature TLS stack via rustls, easy to review and ship as
   a binary.

## Design

Modules in a single crate:

- `src/config.rs` — `Config::from_env()`. Validates host is an absolute
  http/https URL without trailing slash, user/app password non-empty, normalizes
  `NEXTCLOUD_ROOT` via the path module.
- `src/path.rs` — path handling:
  - Normalize tool paths: strip leading/trailing `/`; reject empty path where a
    file/dir is required; reject NUL, `.`, `..`, and empty inner segments after
    collapsing? No: reject duplicate slashes and `.`/`..` (strict, no
    collapsing) to keep behavior predictable.
  - `encode_path` percent-encodes each segment (RFC 3986 unreserved kept).
  - `full_path(root, path)` joins optional root with normalized path.
  - List results report paths relative to the configured root.
- `src/webdav.rs` — `WebDavClient` (reqwest, rustls):
  - `list(path)` — `PROPFIND Depth: 1`, parses `d:multistatus` with quick-xml
    (namespace-aware local names), returns entries excluding the collection
    itself: `{ name, path, is_dir, size, content_type, etag, last_modified }`.
  - `read(path)` — `GET`, enforces 5 MiB cap while reading, returns bytes +
    content-type + etag. Tool layer decides text vs base64: valid UTF-8 without
    NUL → text; otherwise base64.
  - `write(path, bytes, content_type, if_match)` — `PUT`:
    - `if_match = None` → `If-None-Match: *` (create-only; 412 → tool error)
    - `Some(etag)` → `If-Match: etag`
    - `Some("*")` → `If-Match: *` (force overwrite)
    Returns status, created (201 vs 204), size, etag.
  - `mkdir(path)` — `MKCOL`.
  - `delete(path)` — `DELETE`.
  - Errors mapped to short messages with HTTP status only (no URLs/secrets).
- `src/tools.rs` — rmcp `#[tool_router(server_handler)]` server exposing:
  - `nc_list(path = "")`
  - `nc_read(path)`
  - `nc_write(path, content, content_type?, if_match?)` — `content_type`
    containing `;base64` decodes base64; that suffix is stripped from the stored
    Content-Type.
  - `nc_mkdir(path)`
  - `nc_delete(path)`
  Tool inputs implement `schemars::JsonSchema`; JSON results are compact.
- `src/main.rs` — init stderr tracing, load config (exit non-zero with message on
  missing vars), construct client + server, `serve(stdio()).await`, `waiting()`.

## Testing

- Unit tests: config validation, path normalize/encode/root-join edge cases
  (`..`, NUL, duplicate slashes, unicode, spaces), base64/content-type parsing,
  `if_match` header selection, PROPFIND XML fixture parsing (namespaces, entities,
  percent-encoded hrefs, collection self-entry), read text/base64 selection.
- Stdio integration test: spawn compiled binary with dummy env, send MCP
  `initialize` and `tools/list`, assert the five tools appear (no network needed).
- Ignored live test (`tests/live_nextcloud.rs`): requires the four env vars and a
  scratch folder; mkdir → list → write → read → safe-overwrite → delete.

## Distribution

- `LICENSE` MIT, README with env/tool docs and OpenCode config snippet.
- CI: fmt, clippy `-D warnings`, tests, `cargo audit` (rustsec action).
- Release workflow on `v*` tags: build macOS arm64/x86_64 + Linux x86_64/aarch64
  release binaries, attach to GitHub Release with SHA-256 checksums.

## Open questions

None blocking v1. HTTP transport + OAuth/multi-user and tag exclusions are
future work if remote (claude.ai) access is ever wanted.
