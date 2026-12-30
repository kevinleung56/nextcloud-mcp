# nextcloud-mcp Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build a lean Rust MCP server exposing five Nextcloud WebDAV file tools over stdio for OpenCode.

**Architecture:** One crate (`nextcloud-mcp`) with `path`, `config`, `webdav`, `tools` modules and a thin `main`. Pure helpers (path rules, XML parsing, content encoding, header selection) are unit-tested; the MCP binary is spawned in stdio integration tests for both modern (`2026-07-28`) and legacy handshakes; an ignored live test exercises Nextcloud end-to-end.

**Tech Stack:** Rust 2024, `rmcp` 3.17.1 (stdio, structured output, legacy+2026-07-28), `tokio`, `reqwest` 0.13 (rustls), `quick-xml`, `serde`/`serde_json`, `schemars`, `base64`, `anyhow`, `tracing`.

**Spec:** `docs/superpowers/specs/2026-12-30-nextcloud-mcp-design.md`
**Research:** `docs/research/2026-12-30-mcp-server-best-practices.md`

## Global Constraints

- MCP transport: stdio only; logs to stderr only; stdout only JSON-RPC.
- Protocol: support `2026-07-28` (`server/discover`, per-request `_meta`, structured content) and legacy `initialize` clients via rmcp 3.17.1.
- Env: `NEXTCLOUD_HOST` (`https://` required, `http://` allowed only for loopback hosts, required), `NEXTCLOUD_USER` (required, no `/`), `NEXTCLOUD_PASSWORD` (required), `NEXTCLOUD_ROOT` (optional, normalized path).
- Tool names exactly: `nc_list`, `nc_read`, `nc_write`, `nc_mkdir`, `nc_delete`; deterministic order; valid chars `[A-Za-z0-9._-]`.
- Every tool: `title`, accurate `description`, typed `Json<T>` input and output structs deriving `Serialize`/`Deserialize`/`JsonSchema`, field doc comments, and annotations (`read_only_hint`, `destructive_hint`, `idempotent_hint`, `open_world_hint`).
- Limits: read ≤ 5 MiB; write ≤ 50 MiB; HTTP connect timeout 10 s, total request timeout 60 s; max 4 concurrent requests; redirects disabled.
- Write semantics: `if_match` absent → `If-None-Match: *` (create-only); `Some(etag)` → `If-Match: <etag>`; `Some("*")` → `If-Match: *`.
- Errors: SEP-1303 — all validation/path/HTTP/timeout/size failures return tool execution errors (`isError: true`) via `Err(String)` with actionable messages; never include credentials, raw URLs, response bodies, or file content.
- License MIT; crate/binary `nextcloud-mcp`; version `0.1.0`.

## Review Focus

- Path traversal inputs (`../x`, `a/../b`, `a//b`, `.`, NUL) → rejected as tool error before any request, never collapsed.
- Paths with spaces/unicode/`%` round-trip through URL encoding and PROPFIND href decoding.
- `nc_write` to existing path without `if_match` → tool error (HTTP 412), no overwrite; `if_match="*"` on missing path → tool error; etag mismatch → tool error.
- Reading binary/oversized files: binary → base64; >5 MiB → tool error without buffering unbounded; no partial file returned.
- Nextcloud/DNS/HTTP failures/timeouts/redirects → tool error, no protocol crash, no credential or URL in message or logs.

---

### Task 1: Scaffold crate, path rules, config

**Files:**
- Create: `Cargo.toml`, `.gitignore`, `LICENSE`, `src/main.rs`, `src/path.rs`, `src/config.rs`

**Interfaces:**
- Produces:
  - `path::PathError` (Display) and `path::normalize_tool_path(input: &str, allow_empty: bool) -> Result<String, PathError>`
  - `path::normalize_root(input: &str) -> Result<String, PathError>`
  - `path::encode_path(path: &str) -> String`
  - `path::full_path(root: &str, path: &str) -> String`
  - `path::percent_decode(input: &str) -> String`
  - `config::Config { host: String, user: String, password: String, root: String }`
  - `Config::from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Config, String>`
  - `Config::from_env() -> Result<Config, String>`
  - `Config::dav_base(&self) -> String`

- [ ] **Step 1: Scaffold files**
  - `Cargo.toml`: package `nextcloud-mcp` 0.1.0, edition 2024, license MIT. Deps: `rmcp = { version = "3.17.1", features = ["transport-io"] }`, `tokio = { version = "1", features = ["macros", "rt-multi-thread", "sync"] }`, `reqwest = { version = "0.13", default-features = false, features = ["rustls", "stream"] }`, `quick-xml = "0.43"`, `serde = { version = "1", features = ["derive"] }`, `serde_json = "1"`, `schemars = "1"` (adjust to the version rmcp re-exports if cargo conflicts), `base64 = "0.23"`, `anyhow = "1"`, `tracing = "0.1"`, `tracing-subscriber = "0.3"`.
  - `.gitignore`: `/target` and `.env`.
  - `LICENSE`: MIT text, `Copyright (c) 2026 Kevin Leung`.
  - `src/main.rs`: `mod config; mod path; mod webdav; mod tools; fn main() {}` (later tasks fill).
- [ ] **Step 2: Write failing tests in `src/path.rs` and `src/config.rs`**
  - Path tests: `normalize_tool_path("/AI/notes/", false) == Ok("AI/notes")`; `normalize_tool_path("", true) == Ok("")`; `normalize_tool_path("", false)` is error; errors for `"a/../b"`, `".."`, `"a/./b"`, `"a//b"`, `"a\0b"`, `"."`. `encode_path("My Folder/ü-1_x") == "My%20Folder/%C3%BC-1_x"`. `percent_decode("My%20Folder/%C3%BC") == "My Folder/ü"`; `%ZZ` stays literal. `full_path("AI", "notes/a.md") == "AI/notes/a.md"`; `full_path("", "a") == "a"`.
  - Config tests with closure lookup: missing host/user/password → `Err` naming the variable; `NEXTCLOUD_HOST="https://cloud.example.com/"` → `"https://cloud.example.com"`; `http://127.0.0.1:8080` allowed; `http://cloud.example.com` and `ftp://...` and host with whitespace rejected; `root="AI/app/"` → `"AI/app"`; `dav_base()` for user `ke vin` is `"https://cloud.example.com/remote.php/dav/files/ke%20vin/"`; user with `/` rejected.
- [ ] **Step 3: Run tests, confirm failure** — `cargo test`.
- [ ] **Step 4: Implement `path.rs` and `config.rs`**
  - Normalization: trim `/` edges; reject NUL; split on `/`; reject empty segment (duplicate slashes after trim), `.`, `..`; reject empty unless `allow_empty`.
  - `encode_path`: percent-encode every byte except ASCII alphanumeric and `-._~`, keeping `/` separators (uppercase hex).
  - `percent_decode`: decode valid `%XX` byte pairs, collect bytes, UTF-8 lossy; leave invalid `%` sequences as-is.
  - Config: trim values; host must be `https://` with non-empty host, no whitespace; `http://` accepted only when host is `localhost`, `127.0.0.1`, or `[::1]`; strip trailing `/`. User non-empty, no `/`, no NUL. Password non-empty (never echoed in errors). Root via `normalize_root` (error names `NEXTCLOUD_ROOT`).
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
  - `pub struct Entry { name, path, is_dir, size: Option<u64>, content_type: Option<String>, etag: Option<String>, last_modified: Option<String> }` (`Serialize`, `Deserialize`, `JsonSchema`, `Debug`, `Clone`, `PartialEq`)
  - `pub struct Downloaded { bytes: Vec<u8>, content_type: Option<String>, etag: Option<String> }`
  - `pub struct WriteResult { status: u16, created: bool, size: usize, etag: Option<String> }`
  - `pub fn parse_multistatus(xml: &str, base_path: &str, root: &str, requested_path: &str) -> anyhow::Result<Vec<Entry>>`
  - `pub fn encode_read_content(bytes: &[u8]) -> (String, &'static str)` (`"text"` or `"base64"`)
  - `pub fn decode_write_content(content: &str, content_type: Option<&str>) -> anyhow::Result<(Vec<u8>, Option<String>)>`
  - `pub fn if_match_header(if_match: Option<&str>) -> (&'static str, &'static str)` returning header name/value (`if-none-match`/`if-match`).
  - `pub struct WebDavClient` with `new(&Config) -> anyhow::Result<Self>` and async `list(path)`, `read(path)`, `write(path, bytes, content_type: Option<&str>, if_match: Option<&str>)`, `mkdir(path)`, `delete(path)`.

- [ ] **Step 1: Write failing helper tests**
  - `parse_multistatus` fixture with `<d:multistatus xmlns:d="DAV:">`, self `<d:response>` for `/remote.php/dav/files/alice/AI/`, file `/remote.php/dav/files/alice/AI/My%20Doc.md` (etag `"abc"`, length 12, `text/markdown`, lastmodified), folder `sub/` with `<d:collection/>`, and outside-root `/remote.php/dav/files/alice/Other/x.txt`. With `base_path="/remote.php/dav/files/alice/"`, `root="AI"`, `requested_path="AI"`: 2 entries sorted by path; paths `"AI/My Doc.md"` and `"AI/sub"`; names `"My Doc.md"`, `"sub"`; dir flags; size; etag `"abc"`; outside-root and self excluded. Requested `"AI/sub"` excludes that folder.
  - `encode_read_content(b"hello") == ("hello".into(), "text")`; invalid UTF-8 or NUL bytes → base64 of the bytes.
  - `decode_write_content("hello", None) == (b"hello".to_vec(), None)`; `decode_write_content("aGVsbG8=", Some("text/plain;base64")) == (b"hello".to_vec(), Some("text/plain".into()))`; invalid base64 is `Err`.
  - `if_match_header(None) == ("if-none-match", "*")`; `Some("*") == ("if-match", "*")`; `Some("\"abc\"") == ("if-match", "\"abc\"")`.
- [ ] **Step 2: Run tests, confirm fail** — `cargo test webdav`.
- [ ] **Step 3: Implement helpers**
  - `parse_multistatus`: walk quick-xml events tracking local names (`name.rsplit(':').next()`), per `<response>` collect href (percent-decode, `strip_prefix(base_path)`, drop outside root), collection flag, length, content-type, etag, last-modified; skip empty href and `path == requested_path`; sort by path.
  - `decode_write_content`: base64 if case-insensitive `content_type` contains `";base64"`; strip that token plus surrounding whitespace from returned type; decode with `base64::engine::general_purpose::STANDARD`.
- [ ] **Step 4: Implement `WebDavClient`**
  - `new`: `reqwest::Client` with rustls, `redirect(Policy::none())`, connect timeout 10 s, request timeout 60 s; store `base_url` (`Config::dav_base()`), `base_path` (`/remote.php/dav/files/{user}/`), user, password, root, and `tokio::sync::Semaphore::new(4)`.
  - Every request acquires a permit, uses `.basic_auth(user, Some(password))`; URL helper `base_url + encode_path(full_path(root, path))` with trailing `/` for `list`/`mkdir`; empty path uses `base_url`.
  - `list`: PROPFIND `Depth: 1`, XML body requesting `resourcetype`, `getcontentlength`, `getcontenttype`, `getetag`, `getlastmodified`; require 207; parse.
  - `read`: GET; non-2xx → error `"Nextcloud returned HTTP {status}"`; reject `content-length > READ_MAX_BYTES`; stream chunks and error once total exceeds cap; capture content-type/etag.
  - `write`: validate non-empty path, `bytes.len() ≤ WRITE_MAX_BYTES` (error names limit); PUT with `if_match_header` and optional `Content-Type`; accept 200/201/204 (`created = status == 201`); capture etag; other statuses → error with status only (412/423 get actionable text: `"file already exists or etag changed (HTTP 412)"` / `"file is locked (HTTP 423)"`).
  - `mkdir`: MKCOL, accept 201 else status error. `delete`: DELETE, accept 200/204/207 else status error.
  - Never include URL, user, password, or response body in error strings or logs.
- [ ] **Step 5: Verify** — `cargo test`; commit.

---

### Task 3: MCP tools and stdio server

**Files:**
- Create: `src/tools.rs`, `src/lib.rs` (re-export `config`, `path`, `webdav`, `tools` modules for integration tests)
- Modify: `src/main.rs`

**Interfaces:**
- Consumes: `Config::from_env`, `WebDavClient`, `webdav::{encode_read_content, decode_write_content}`, `Entry`.
- Produces:
  - `pub struct NextcloudMcp { client: std::sync::Arc<WebDavClient> }` with `pub fn new(client: WebDavClient) -> Self`
  - Input structs (`Deserialize + JsonSchema`, field doc comments): `ListParams { #[serde(default)] path: String }`, `ReadParams { path: String }`, `WriteParams { path: String, content: String, #[serde(default)] content_type: Option<String>, #[serde(default)] if_match: Option<String> }`, `MkdirParams { path: String }`, `DeleteParams { path: String }`.
  - Output structs (`Serialize + JsonSchema`): `ListOutput { entries: Vec<Entry> }`; `ReadOutput { path: String, content_type: Option<String>, etag: Option<String>, size: usize, encoding: String, content: String }`; `WriteOutput { path: String, created: bool, size: usize, etag: Option<String> }`; `PathOkOutput { path: String, ok: bool }`.
  - Every tool returns `Result<rmcp::Json<Output>, String>`; `Err(String)` for all validation/upstream errors.

- [ ] **Step 1: Write failing stdio integration test `tests/mcp_stdio.rs`**
  - Helper spawns `env!("CARGO_BIN_EXE_nextcloud-mcp")` with dummy env (`NEXTCLOUD_HOST=http://127.0.0.1:9`, `NEXTCLOUD_USER=test`, `NEXTCLOUD_PASSWORD=x`) and reads stdout lines with 10 s timeout.
  - Test 1 (modern): send `server/discover` with `_meta` protocolVersion `2026-07-28`; assert result has `"resultType":"complete"`, `supportedVersions` includes `"2026-07-28"`, `capabilities` has `tools`; send `tools/list` with `_meta`; assert exactly 5 names in order `nc_list, nc_read, nc_write, nc_mkdir, nc_delete`; each has `title`, non-empty `description`, `inputSchema`, `outputSchema`, and `annotations` (`nc_list`/`nc_read` `readOnlyHint: true`; `nc_write` `destructiveHint: true`).
  - Test 2 (legacy fallback): send `initialize` protocolVersion `2025-06-18` (id 1), await result, send `notifications/initialized`, send `tools/list` id 2, assert 5 tool names present.
  - Test 3 (tool error): send `tools/call` for `nc_list` with `{"path":"../etc"}` (modern `_meta`); assert JSON-RPC `result.isError == true`, text content mentions invalid path, no `"x"` password, and no JSON-RPC `error` field.
- [ ] **Step 2: Run test, confirm fail** — `cargo test --test mcp_stdio`.
- [ ] **Step 3: Implement `tools.rs`, `lib.rs`, `main.rs`**
  - `#[derive(Clone)]` server; `#[tool_router(server_handler)]` impl with five `#[tool(name = "...", title = "...", description = "...", annotations(read_only_hint = ..., destructive_hint = ..., idempotent_hint = ..., open_world_hint = true))]` async methods returning `Result<Json<Output>, String>`.
  - Annotations: list/read = read_only true, destructive false, idempotent true; write = read_only false, destructive true, idempotent false; mkdir = read_only false, destructive false, idempotent false; delete = read_only false, destructive true, idempotent false.
  - `nc_read`: call client, `encode_read_content(&bytes)`, build `ReadOutput`.
  - `nc_write`: `decode_write_content` → check `WRITE_MAX_BYTES` → client write → `WriteOutput`; map all errors to `Err(message)`.
  - `nc_list`: wrap entries; `nc_mkdir`/`nc_delete`: `PathOkOutput { path, ok: true }`.
  - `main`: init `tracing_subscriber::fmt().with_writer(std::io::stderr).with_ansi(false).with_max_level(tracing::Level::INFO).init()`; load config (error → eprintln + exit(2)); construct client/server; `server.serve(rmcp::transport::stdio()).await?; service.waiting().await?;`.
- [ ] **Step 4: Verify** — `cargo test`; confirm `cargo run` with missing env exits 2 and prints to stderr; commit.

---

### Task 4: Live smoke test and README

**Files:**
- Create: `tests/live_nextcloud.rs`, `README.md`

**Interfaces:**
- Consumes: `nextcloud_mcp::{config::Config, webdav::WebDavClient}`.

- [ ] **Step 1: Write ignored live test**
  - `#[tokio::test] #[ignore]` reads env vars via `Config::from_env`; unique folder `mcp-smoke-{pid}` under configured root; `mkdir`, `list` sees folder, `write` text (`if_match=None`), second create-only write same path errors, `read` returns same bytes/etag, safe overwrite with etag succeeds, `write("*")` on new path errors, `delete` file + folder. Cleanup at end best-effort.
- [ ] **Step 2: Run once with real env** — `NEXTCLOUD_HOST=https://cloud.example.com NEXTCLOUD_USER=youruser NEXTCLOUD_PASSWORD=... NEXTCLOUD_ROOT=mcp-smoke cargo test --test live_nextcloud -- --ignored --nocapture`; verify pass and clean scratch folder.
- [ ] **Step 3: Write README**
  - Sections: What it is, Install (build/release binary, checksum verification), Environment variables table, Tools table (names, annotations, semantics, limits), OpenCode V2 config snippet:
    ```jsonc
    {"mcp":{"servers":{"nextcloud":{"type":"local","command":["/Users/you/.local/bin/nextcloud-mcp"],"environment":{"NEXTCLOUD_HOST":"https://cloud.example.com","NEXTCLOUD_USER":"youruser","NEXTCLOUD_PASSWORD":"{env:NEXTCLOUD_APP_PASSWORD}","NEXTCLOUD_ROOT":"AI"}}}}}
    ```
  - Security section: stdio only/no port; app password is account-wide and revocable in Nextcloud; pass via per-server env (`{env:...}`), never commit; `NEXTCLOUD_ROOT` is a cooperative guardrail; HTTPS required; least-privilege folder; tool descriptions/annotations reviewed; pin releases and verify checksums.
- [ ] **Step 4: Verify** — `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`; commit.

---

### Task 5: CI and release workflows

**Files:**
- Create: `.github/workflows/ci.yml`, `.github/workflows/release.yml`

- [ ] **Step 1: Write `ci.yml`**
  - On push/PR: Rust stable; `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, and cargo audit (`rustsec/audit-check@v2` with `token: ${{ secrets.GITHUB_TOKEN }}`).
- [ ] **Step 2: Write `release.yml`**
  - On `push: tags: ['v*']`: matrix `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`; build release, package `nextcloud-mcp-<tag>-<target>.tar.gz` with binary + LICENSE + README, generate `.sha256`, upload assets with `softprops/action-gh-release`.
- [ ] **Step 3: Verify** — `cargo build --release`; `ls target/release/nextcloud-mcp`; validate YAML with `ruby -ryaml -e ...` if available; `git status` clean; commit.

---

## Self-review notes

- Spec coverage: all tools, env vars, protocol modes, annotations, structured outputs, limits, path rules, security requirements, tests, README, CI/release mapped to Tasks 1–5.
- Types consistent across tasks: `Entry`, `Downloaded`, `WriteResult`, `Config`, `WebDavClient`, `NextcloudMcp`, output structs.
- Review Focus cases each have a concrete test in Task 1/2/3/4.
