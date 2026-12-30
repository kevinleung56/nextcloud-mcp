# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and this project uses
[Semantic Versioning](https://semver.org/).

## [1.0.0] - 2026-12-30

### Added

- Lean MCP server over stdio with five Nextcloud Files tools: `nc_list`,
  `nc_read`, `nc_write`, `nc_mkdir`, `nc_delete`.
- MCP `2026-07-28` support (`server/discover`, per-request `_meta`, structured
  content, tool annotations/titles) plus legacy `initialize` fallback via rmcp.
- Fail-closed writes: create-only by default (`If-None-Match: *`), etag-safe
  overwrite (`If-Match`), and explicit force overwrite (`"*"`); base64 binary
  uploads using the `;base64` content-type suffix.
- `NEXTCLOUD_ROOT` folder confinement with root-relative listing paths.
- Path traversal validation, percent-encoding, HTTPS enforcement (loopback
  http only for tests), disabled redirects, request/connect timeouts, and a
  4-request concurrency cap.
- Size caps: 5 MiB reads, 50 MiB writes (pre-checked before base64 decode),
  8 MiB PROPFIND listings with streaming enforcement.
- Actionable SEP-1303 tool execution errors for validation, HTTP status,
  timeout, size, and connection failures; credentials/URLs/response bodies are
  never surfaced.
- Unit tests, MCP stdio integration tests (modern + legacy + tool errors),
  mock-HTTP safety tests, and an ignored live Nextcloud smoke test.
- README, MIT license, CI (fmt, clippy, tests, cargo audit), and tagged release
  workflow producing macOS/Linux binaries with SHA-256 checksums.
