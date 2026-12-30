# AGENTS.md

Guidance for agents working in `nextcloud-mcp` (lean Rust MCP server for
Nextcloud WebDAV over stdio). Keep this file current when behavior or process
changes.

## Scope (v1)

Files-only stdio MCP server with five tools: `nc_list`, `nc_read`, `nc_write`,
`nc_mkdir`, `nc_delete`. Auth is a Nextcloud app password from env
(`NEXTCLOUD_HOST`, `NEXTCLOUD_USER`, `NEXTCLOUD_PASSWORD`, optional
`NEXTCLOUD_ROOT`). Out of scope by design: HTTP transport, OAuth/multi-user,
other Nextcloud apps, tag exclusions, chunked uploads.

## Commands

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test                      # unit + mock HTTP + stdio tests; live test ignored
cargo build --release --locked
```

- **MSRV:** Rust **1.89** (`rust-version` in `Cargo.toml`, mirrored by the CI
  `msrv` job). Locked `uuid` is what forces 1.89.
- **Live test (ignored):** requires real Nextcloud env vars and a scratch folder;
  never commit credentials or print them. Run with
  `cargo test --test live_nextcloud -- --ignored --nocapture`.
- Tests use no external network: `tests/webdav_http.rs` runs a local
  `TcpListener` mock server; `tests/mcp_stdio.rs` spawns the compiled binary.

## Layout and invariants

- `src/path.rs` — strict path normalization (rejects NUL, `.`, `..`, empty
  segments/duplicate slashes; trims outer `/`), percent-encoding/decoding, root
  join. Paths returned to clients are always relative to `NEXTCLOUD_ROOT`.
- `src/config.rs` — env parsing. Host must be `https://`; `http://` only for
  loopback. Hosts with path/userinfo/query/fragment are rejected.
- `src/webdav.rs` — client and helpers.
  - `list()` PROPFIND depth 1; paths are root-relative and the listed folder
    itself is excluded. A 207 whose hrefs never match the configured user
    prefix returns an error (never a silent empty list).
  - `read()`/`read_range()` use HTTP Range (`offset`/`limit`); default/max
    `READ_MAX_BYTES = 256 KiB`. Chunks are capped while streaming. Parses
    `Content-Range` for `total_size`/`truncated`/`next_offset`; partial (206)
    text chunks trim an incomplete trailing UTF-8 sequence and defer it to
    `next_offset`; HTTP 416 returns an empty chunk (empty file/offset past EOF);
    `read_range_with_etag()` sends optional `If-Match` for consistent paging.
  - `write()` uses `If-None-Match: *` when `if_match` is omitted (create-only),
    `If-Match: <etag>` for safe overwrite, `If-Match: *` for force overwrite.
    `WRITE_MAX_BYTES = 10 MiB`; size is pre-checked before base64 decode.
  - `delete()` accepts only 200/204; HTTP 207 is treated as failure and parses
    inner `<status>` codes (e.g. `delete failed (HTTP 423)`).
  - `PROPFIND_MAX_BYTES = 8 MiB`; connect timeout 10 s, request timeout 60 s,
    redirects disabled, 4 concurrent requests (`Semaphore`).
  - Error messages never include credentials, URLs, response bodies, or file
    content; request errors map to fixed generic messages.
- `src/tools.rs` — rmcp server. Tools are listed in deterministic alphabetical
  order (rmcp router behavior). Each tool has a top-level `title`, title in
  annotations, description, schemas, and annotations. Tool failures use SEP-1303
  tool execution errors (`Err(String)` → `isError: true`), not JSON-RPC errors.
  Validate `if_match` / read `etag` / `content_type` header values and read
  limits before network calls. `ReadOutput` includes `offset`, `total_size`,
  `truncated`, `complete`, and `next_offset`; `complete` is true only when
  `offset == 0 && !truncated`, and the description warns never to overwrite
  from partial content (only when `complete` or fully assembled from offset 0).
- `src/lib.rs` exposes modules for integration tests; `src/main.rs` runs stdio
  with tracing to stderr only. Never write non-MCP data to stdout.

## Protocol notes

- Built on rmcp 3.17.x: supports MCP `2026-07-28` (`server/discover`,
  per-request `_meta`, structured content) and legacy `initialize` fallback.
- `#[tool_handler(version = "...")]` needs a string literal; keep it in sync
  with `Cargo.toml` version (currently `1.0.0`).

## Hygiene / privacy

- Never commit real hostnames, usernames, email addresses, or local
  `/Users/<name>` paths. Use placeholders (`cloud.example.com`, `youruser`,
  `alice`) in code, tests, docs, and commit metadata. History was previously
  scrubbed with a rewrite — do not reintroduce personal identifiers.
- Do not commit `.DS_Store` (ignored), secrets, app passwords, or config
  backups. App passwords live in env or OS Keychain, never in repo/config.
- Update `README.md` and `CHANGELOG.md` for user-visible changes; update the
  design/research docs under `docs/` when scope/architecture changes.

## Release process

- Version lives in `Cargo.toml` (and the literal in `tools.rs`); bump both and
  update `CHANGELOG.md`.
- Tag `vX.Y.Z` and push the tag; `.github/workflows/release.yml` runs fmt,
  clippy, tests first, then builds 4 targets (aarch64/x86_64 macOS on
  `macos-15`/`macos-15-intel`, x86_64/aarch64 Linux on `ubuntu-latest`/
  `ubuntu-24.04-arm`) and publishes tarballs + SHA-256 to GitHub Releases.
- Pin third-party GitHub Actions to full commit SHAs (workflows already do).
- This repo's `origin` is SSH (`git@github.com:kevinleung56/nextcloud-mcp.git`):
  the local `gh` OAuth token has no `workflow` scope, so HTTPS pushes of
  workflow files fail; push over SSH. `gh` API/CLI works for releases/run logs.

## Local OpenCode usage (do not commit secrets)

- Install binary as `~/.local/bin/nextcloud-mcp`; a launcher script may fetch
  `NEXTCLOUD_PASSWORD` from the macOS Keychain and exec the binary.
- OpenCode V2 config registers it under `mcp.servers.nextcloud` (`type: local`,
  command launcher, env `NEXTCLOUD_HOST`/`NEXTCLOUD_USER`). Config changes apply
  live. Prefer `NEXTCLOUD_ROOT` to confine tool paths if desired — remember it
  is a cooperative guardrail, not a security boundary.

## Known gaps / future ideas

- No PDF/Office text extraction or OCR; binary reads return base64 chunks.
- No recursive search, move/copy tools, or chunked/resumable uploads.
- `nc_write` sends content through model context; large uploads would be better
  served by a future local-path streaming upload tool (`nc_upload_file`).
