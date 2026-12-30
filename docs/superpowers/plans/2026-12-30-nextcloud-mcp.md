# nextcloud-mcp Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build a lean Rust MCP server exposing five Nextcloud WebDAV file tools over stdio for OpenCode.

**Architecture:** One crate (`nextcloud-mcp`) with `path`, `config`, `webdav`, `tools` modules and a thin `main`. Pure helpers (path rules, XML parsing, content encoding, header selection) are unit-tested; the MCP binary is spawned in a stdio integration test; an ignored live test exercises Nextcloud end-to-end.

**Tech Stack:** Rust 2024, `rmcp` 3.17 (stdio), `tokio`, `reqwest` 0.13 (rustls), `quick-xml`, `serde`/`serde_json`, `base64`, `anyhow`, `tracing`.

**Spec:** `docs/superpowers/specs/2026-12-30-nextcloud-mcp-design.md`

## Global Constraints

- MCP transport: stdio only; logs to stderr only.
- Env: `NEXTCLOUD_HOST` (http/https URL, required), `NEXTCLOUD_USER` (required, no `/`), `NEXTCLOUD_PASSWORD` (required), `NEXTCLOUD_ROOT` (optional, normalized like a path).
- Tool names exactly: `nc_list`, `nc_read`, `nc_write`, `nc_mkdir`, `nc_delete`.
- Limits: read ≤ 5 MiB; write ≤ 50 MiB.
- Write semantics: `if_match` absent → `If-None-Match: *` (create-only); `Some(etag)` → `If-Match: <etag>`; `Some("*")` → `If-Match: *`.
- Errors returned as MCP tool-level errors (`CallToolResult::error`) with short messages; never include credentials, raw URLs, or response bodies.
- License MIT; crate/binary name `nextcloud-mcp`; version `0.1.0`.

## Review Focus

- Path traversal inputs (`../x`, `a/../b`, `a//b`, `.`, NUL) → rejected, never collapsed or sent.
- Paths with spaces/unicode/`%` round-trip correctly through URL encoding and PROPFIND href decoding.
- `nc_write` to an existing path without `if_match` must fail (412) and not overwrite; `if_match="*"` overwrites only existing.
- Reading binary or oversized files must not corrupt or blow memory: binary → base64, >5 MiB → error.
- A Nextcloud/DNS/HTTP failure must surface as a tool error, never a protocol crash or hang.

---

### Task 1: Scaffold crate, path rules, config

**Files:**
- Create: `Cargo.toml`, `.gitignore`, `LICENSE`, `src/main.rs`, `src/path.rs`, `src/config.rs`

**Interfaces:**
- Produces:
  - `path::normalize_tool_path(input: &str, allow_empty: bool) -> Result<String, PathError>`
  - `path::normalize_root(input: &str) -> Result<String, PathError>`
  - `path::encode_path(path: &str) -> String`
  - `path::full_path(root: &str, path: &str) -> String`
  - `path::percent_decode(input: &str) -> String`
  - `config::Config { host: String, user: String, password: String, root: String }`
  - `Config::from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Config, String>`
  - `Config::from_env() -> Result<Config, String>`
  - `Config::dav_base(&self) -> String`

- [ ] **Step 1: Scaffold files**
  - `Cargo.toml`: package `nextcloud-mcp` 0.1.0, edition 2024, license MIT. Deps: `rmcp = { version = "3.17", features = ["transport-io"] }`, `tokio = { version = "1", features = ["macros", "rt-multi-thread"] }`, `reqwest = { version = "0.13", default-features = false, features = ["rustls", "stream"] }`, `quick-xml = "0.43"`, `serde = { version = "1", features = ["derive"] }`, `serde_json = "1"`, `schemars = "1"` (match rmcp's schemars version if cargo conflicts), `base64 = "0.23"`, `anyhow = "1"`, `tracing = "0.1"`, `tracing-subscriber = "0.3"`. Dev-dep: none.
  - `.gitignore`: `/target` and `.env`.
  - `LICENSE`: MIT text, `Copyright (c) 2026 Kevin Leung`.
  - `src/main.rs`: `mod config; mod path; mod webdav; mod tools; fn main() {}` (later tasks fill).
- [ ] **Step 2: Write failing tests in `src/path.rs` and `src/config.rs`**
  - Path tests: `normalize_tool_path("/AI/notes/", false) == Ok("AI/notes")`; `normalize_tool_path("", true) == Ok("")`; `normalize_tool_path("", false)` is error; errors for `"a/../b"`, `".."`, `"a/./b"`, `"a//b"`, `"a\0b"`, `"."`. `encode_path("My Folder/ü-1_x") == "My%20Folder/%C3%BC-1_x"`. `percent_decode("My%20Folder/%C3%BC") == "My Folder/ü"` and leaves `%ZZ` literal. `full_path("AI", "notes/a.md") == "AI/notes/a.md"`; `full_path("", "a") == "a"`.
  - Config tests with closure lookup: missing host/user/password each return `Err` naming the variable; `NEXTCLOUD_HOST="https://cloud.example.com/"` normalizes to `"https://cloud.example.com"`; host without http/https or containing whitespace is Err; `root="AI/app/"` → `"AI/app"`; `dav_base()` for user `ke vin` is `"https://cloud.example.com/remote.php/dav/files/ke%20vin/"`; config with `/` in user is Err.
- [ ] **Step 3: Run tests, confirm failure** — `cargo test` (stub returns `todo!()` or compile error expected).
- [ ] **Step 4: Implement `path.rs` and `config.rs`**
  - Normalization: trim `/` edges; reject NUL; split on `/`; reject empty segment (duplicate slashes after trim), `.` and `..`; reject empty unless `allow_empty`.
  - `encode_path`: percent-encode every byte except ASCII alphanumeric and `-._~`, keeping `/` separators (uppercase hex).
  - `percent_decode`: decode valid `%XX` byte pairs, collect bytes, UTF-8 lossy; leave invalid `%` sequences as-is.
  - Config: trim values; host must start with `http://` or `https://`, have non-empty host part, no whitespace; strip trailing `/`. User non-empty, no `/`, no NUL. Password non-empty (never echoed in errors). Root via `normalize_root` (error mapped to message naming `NEXTCLOUD_ROOT`).
- [ ] **Step 5: Verify** — `cargo test` passes; commit.

---

### Task 2: WebDAV helpers and client

**Files:**
- Create: `src/webdav.rs`

**Interfaces:**
- Consumes: `Config`, `path::{normalize_tool_path, encode_path, full_path, percent_decode}`.
- Produces:
  - `pub const READ_MAX_BYTES: usize = 5 * 1024 * 1024;`
  - `pub const WRITE_MAX_BYTES: usize = 50 * 1024 * 1024;`
  - `pub struct Entry { name, path, is_dir, size: Option<u64>, content_type: Option<String>, etag: Option<String>, last_modified: Option<String> }` (`Serialize`, `Deserialize`, `Debug`, `Clone`, `PartialEq`)
  - `pub struct Downloaded { bytes: Vec<u8>, content_type: Option<String>, etag: Option<String> }`
  - `pub struct WriteResult { status: u16, created: bool, size: usize, etag: Option<String> }`
  - `pub fn parse_multistatus(xml: &str, base_path: &str, root: &str, requested_path: &str) -> anyhow::Result<Vec<Entry>>`
  - `pub fn encode_read_content(bytes: &[u8]) -> (String, &'static str)` (`"text"` or `"base64"`)
  - `pub fn decode_write_content(content: &str, content_type: Option<&str>) -> anyhow::Result<(Vec<u8>, Option<String>)>`
  - `pub fn if_match_headers(if_match: Option<&str>) -> Vec<(&'static str, &'static str)>`? Simpler: `pub fn if_match_header(if_match: Option<&str>) -> (&'static str, &'static str)` returning (`IF_NONE_MATCH`/`IF_MATCH`, value).
  - `pub struct WebDavClient` with `new(&Config) -> anyhow::Result<Self>` and async `list(path)`, `read(path)`, `write(path, bytes, content_type: Option<&str>, if_match: Option<&str>)`, `mkdir(path)`, `delete(path)`.

- [ ] **Step 1: Write failing helper tests**
  - `parse_multistatus` fixture with `<d:multistatus xmlns:d="DAV:">`, self `<d:response>` for `/remote.php/dav/files/alice/AI/`, file `/remote.php/dav/files/alice/AI/My%20Doc.md` (etag `"abc"`, `getcontentlength` 12, `getcontenttype` `text/markdown`, `getlastmodified` date), folder `sub/` with `<d:resourcetype><d:collection/></d:resourcetype>`, and an entry outside root `/remote.php/dav/files/alice/Other/x.txt`. With `base_path="/remote.php/dav/files/alice/"`, `root="AI"`, `requested_path="AI"`: returns 2 entries sorted by path; paths `"AI/My Doc.md"` and `"AI/sub"`; names `"My Doc.md"`, `"sub"`; dir flags; size; etag preserved `"abc"`; outside-root and self entries excluded. Requested `"AI/sub"` excludes that folder.
  - `encode_read_content(b"hello") == ("hello".into(), "text")`; invalid UTF-8 or bytes containing NUL → base64 of bytes.
  - `decode_write_content("hello", None) == (b"hello".to_vec(), None)`; `decode_write_content("aGVsbG8=", Some("text/plain;base64")) == (b"hello".to_vec(), Some("text/plain".into()))`; invalid base64 is `Err`.
  - `if_match_header(None) == ("if-none-match", "*")`; `Some("*") == ("if-match", "*")`; `Some("\"abc\"") == ("if-match", "\"abc\"")`.
- [ ] **Step 2: Run tests, confirm fail** — `cargo test webdav`.
- [ ] **Step 3: Implement helpers**
  - `parse_multistatus`: walk quick-xml events tracking local names (`name.rsplit(':').next()`), collect per `<response>`: href (percent-decode, `strip_prefix(base_path)`, reject if outside root), resourcetype collection flag, getcontentlength, getcontenttype, getetag, getlastmodified. Skip empty href and `path == requested_path`. Sort by path.
  - `decode_write_content`: base64 detect by case-insensitive `content_type` containing `";base64"`; strip that token plus surrounding whitespace from returned content type; use `base64::engine::general_purpose::STANDARD`.
- [ ] **Step 4: Implement `WebDavClient`**
  - `new`: build `reqwest::Client` with timeouts (connect 10s, request 60s) and rustls; store `base_url` (`Config::dav_base()`), `base_path` (URL path decoded prefix `/remote.php/dav/files/{user}/`), user, password, root.
  - URL helper for relative path: `base_url + encode_path(full_path(root, path))`; for `list`/`mkdir` ensure trailing `/`; empty path uses `base_url` itself.
  - `list`: PROPFIND with `Depth: 1`, XML body requesting `resourcetype, getcontentlength, getcontenttype, getetag, getlastmodified`; require 207; parse with `parse_multistatus`.
  - `read`: GET; reject non-2xx; reject if `content-length > READ_MAX_BYTES`; stream chunks and fail once total > `READ_MAX_BYTES`; collect `content-type`/`etag` headers.
  - `write`: validate path non-empty, bytes ≤ `WRITE_MAX_BYTES`; PUT with `if_match_header` and optional `Content-Type`; accept 200/201/204 (created = status == 201); return etag header if present; else bail with `"Nextcloud returned HTTP {status}"`.
  - `mkdir`: MKCOL; accept 201; else status error. `delete`: DELETE; accept 200/204/207; else status error.
  - All requests `.basic_auth(user, Some(password))`; never put URL/user/password into error messages.
- [ ] **Step 5: Verify** — `cargo test`; commit.

---

### Task 3: MCP tools and stdio server

**Files:**
- Create: `src/tools.rs`
- Modify: `src/main.rs`

**Interfaces:**
- Consumes: `Config::from_env`, `WebDavClient`, `webdav::{encode_read_content, decode_write_content}`.
- Produces:
  - `pub struct NextcloudMcp { client: std::sync::Arc<WebDavClient> }` with `pub fn new(client: WebDavClient) -> Self`
  - Tool params structs (`Deserialize + JsonSchema`): `ListParams { #[serde(default)] path: String }`, `ReadParams { path: String }`, `WriteParams { path: String, content: String, #[serde(default)] content_type: Option<String>, #[serde(default)] if_match: Option<String> }`, `MkdirParams { path: String }`, `DeleteParams { path: String }`.
  - Tool results (JSON text in `CallToolResult::success`): `nc_list` → `{"entries": Entry[]}`; `nc_read` → `{"path","content_type","etag","size","encoding","content"}`; `nc_write` → `{"path","created","size","etag"}`; `nc_mkdir` / `nc_delete` → `{"path","ok":true}`.

- [ ] **Step 1: Write failing stdio integration test `tests/mcp_stdio.rs`**
  - Spawn `env!("CARGO_BIN_EXE_nextcloud-mcp")` with dummy env (`NEXTCLOUD_HOST=http://127.0.0.1:9`, `NEXTCLOUD_USER=test`, `NEXTCLOUD_PASSWORD=x`), piped stdio.
  - Write initialize request (protocol `2025-06-18`, id 1), then after result send `notifications/initialized`, then `tools/list` id 2.
  - Read stdout lines with a 10s timeout; assert id 1 result exists and tools/list result contains names `nc_list`, `nc_read`, `nc_write`, `nc_mkdir`, `nc_delete` (5 total); kill child.
  - Also assert a `tools/call` for `nc_read` with missing path? (schema failure optional; skip).
- [ ] **Step 2: Run test, confirm fail**.
- [ ] **Step 3: Implement `tools.rs` and `main.rs`**
  - `#[derive(Clone)]` server; `#[tool_router(server_handler)]` impl with five `#[tool(name = "...", description = "...")]` async methods returning `Result<CallToolResult, rmcp::ErrorData>`; each awaits client method; on `Err(e)` return `Ok(CallToolResult::error(vec![ContentBlock::text(e.to_string())]))`; on `Ok` serialize JSON and return success content.
  - `main`: init `tracing_subscriber::fmt().with_writer(std::io::stderr).with_max_level(tracing::Level::INFO).init()`; load config (on error print to stderr and exit(2)); build client/server; `server.serve(rmcp::transport::stdio()).await?; service.waiting().await?;`.
- [ ] **Step 4: Verify** — `cargo test` passes including stdio test; `cargo run` with missing env exits 2 with message on stderr; commit.

---

### Task 4: Live smoke test and README

**Files:**
- Create: `tests/live_nextcloud.rs`, `README.md`

**Interfaces:**
- Consumes: `WebDavClient` public methods (need `pub mod` or make crate a lib; if binary-only, move modules to `src/lib.rs` re-exporting `Config`, `WebDavClient`, and have `main.rs` use the lib).
- Produces: ignored integration test `live_roundtrip`; README sections (Install, Config, Tools, OpenCode config, Safety, License).

- [ ] **Step 1: Write ignored live test**
  - `#[tokio::test] #[ignore]` reads the four env vars; uses root or a `mcp-smoke-{pid}` subfolder under configured root; `mkdir`, `list` sees folder, `write` text file (`if_match=None`), second create-only write to same path errors, `read` returns same bytes/etag, safe overwrite with etag succeeds, `write("*")` on new path errors, delete file+folder.
- [ ] **Step 2: Run it once with real env** (user supplies `NEXTCLOUD_PASSWORD`; use scratch folder e.g. `NEXTCLOUD_ROOT=mcp-smoke`) — `cargo test --test live_nextcloud -- --ignored --nocapture`; verify pass, clean up any leftovers manually if assertions failed.
- [ ] **Step 3: Write README**
  - Include exact tools table, env var table, build (`cargo build --release`), OpenCode V2 config snippet:
    ```jsonc
    {"mcp":{"servers":{"nextcloud":{"type":"local","command":["/Users/you/.local/bin/nextcloud-mcp"],"environment":{"NEXTCLOUD_HOST":"https://cloud.example.com","NEXTCLOUD_USER":"youruser","NEXTCLOUD_PASSWORD":"{env:NEXTCLOUD_APP_PASSWORD}","NEXTCLOUD_ROOT":"AI"}}}}}
    ```
  - Warn: app password is account-wide; use `NEXTCLOUD_ROOT` to confine; reads/writes ≤ limits; secrets via env only.
- [ ] **Step 4: Verify** — `cargo fmt --check && cargo clippy -- -D warnings && cargo test`; commit.

---

### Task 5: CI and release workflows

**Files:**
- Create: `.github/workflows/ci.yml`, `.github/workflows/release.yml`

- [ ] **Step 1: Write `ci.yml`**
  - On push/PR: Rust stable; steps `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, and `rustsec/audit-check@v2` with `token: ${{ secrets.GITHUB_TOKEN }}` (skip audit job if action unavailable? use `cargo install cargo-audit --locked && cargo audit` cache-less fallback).
- [ ] **Step 2: Write `release.yml`**
  - On `push: tags: ['v*']`: matrix: `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`; build release, tar/zip binary named `nextcloud-mcp-<tag>-<target>.tar.gz`, generate `.sha256` files, upload all to `softprops/action-gh-release`.
- [ ] **Step 3: Verify YAML locally and test build** — `cargo build --release`; `ls target/release/nextcloud-mcp`; `git status` clean; commit.

---

## Self-review notes

- Spec coverage: all tools, env vars, limits, path rules, tests, README, CI/release are mapped to Tasks 1–5.
- Type names consistent: `Entry`, `WriteResult`, `Config`, `WebDavClient`, `NextcloudMcp`.
- Review-Focus cases each have a concrete test in Task 1/2/3/4.
