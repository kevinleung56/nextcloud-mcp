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
- `NEXTCLOUD_ROOT` folder confinement with root-relative listing paths; folder
  listing errors when no href matches the configured `NEXTCLOUD_USER` prefix.
- Path traversal validation, percent-encoding, HTTPS enforcement (loopback
  http only for tests), disabled redirects, request/connect timeouts, and a
  4-request concurrency cap.
- Read chunks of up to 256 KiB per call (default and maximum) with `offset` and
  `limit` parameters backed by HTTP Range requests, reporting chunk offset and
  etag for safe overwrites.
- Write cap of 10 MiB with a pre-decode size check; PROPFIND listings streamed
  with an 8 MiB cap; DELETE treats HTTP 207 multi-status as failure and reports
  inner status codes.
- Actionable SEP-1303 tool execution errors for validation (including
  `if_match`/`content_type` header validation), HTTP status (including 405
  mkdir and 409 write hints), timeout, size, and connection failures;
  credentials/URLs/response bodies are never surfaced.
- Unit tests, MCP stdio integration tests (modern + legacy + tool errors),
  mock-HTTP safety tests, and an ignored live Nextcloud smoke test.
- README, MIT license, MSRV 1.89, CI (fmt, clippy, tests, MSRV check, cargo
  audit), and tagged release workflow that runs tests first, pins third-party
  actions to commit SHAs, and produces SHA-256 checksummed macOS/Linux binaries.
