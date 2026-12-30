# MCP server best practices — research notes

**Date:** 2026-12-30
**Sources:**
- MCP spec 2026-07-28 — Tools: https://modelcontextprotocol.io/specification/2026-07-28/server/tools
- MCP spec 2026-07-28 — stdio transport: https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio
- MCP spec 2026-07-28 — Discovery (`server/discover`): https://modelcontextprotocol.io/specification/2026-07-28/server/discover
- MCP spec 2026-07-28 — Key changes/changelog: https://modelcontextprotocol.io/specification/2026-07-28/changelog
- Security Best Practices: https://modelcontextprotocol.io/docs/2026-07-28/tutorials/security/security_best_practices
- Local Server Security: https://modelcontextprotocol.io/docs/2026-07-28/tutorials/security/local-server-security
- Build an MCP server (logging, annotations, structured content): https://modelcontextprotocol.io/docs/2026-07-28/develop/build-server
- SEP-1303 input validation errors as tool execution errors: https://modelcontextprotocol.io/seps/1303-input-validation-errors-as-tool-execution-errors
- Client best practices (progressive discovery, code mode): https://modelcontextprotocol.io/docs/2026-07-28/develop/clients/client-best-practices
- rmcp 3.17.1 / rust-sdk README & examples (supports 2026-07-28 + legacy): https://github.com/modelcontextprotocol/rust-sdk
- Nextcloud WebDAV API: https://docs.nextcloud.com/server/latest/developer_manual/client_apis/WebDAV/basic.html

## Checklist applied to nextcloud-mcp

### Protocol and transport
- Target MCP `2026-07-28` (stateless, per-request `_meta`, `server/discover`,
  required `resultType`, cache fields) while remaining compatible with legacy
  `initialize` clients via rmcp 3.17.1. Test both eras.
- stdio only: no listening socket; stdout carries only newline-delimited JSON-RPC
  messages; all logging to stderr; exit on stdin EOF.
- Static, deterministic tool list (no per-connection variation, no listChanged).

### Tool design
- Small focused tool set (5); names match `[A-Za-z0-9._-]` and are unique.
- Each tool has a human `title`, accurate `description` (purpose, side effects,
  `if_match` semantics, limits), and field doc comments that become schema
  descriptions. Descriptions are truthful and contain no unrelated instructions.
- Annotations: `readOnlyHint`, `destructiveHint`, `idempotentHint`,
  `openWorldHint`, chosen per tool (list/read read-only; write/delete
  destructive; fail-closed writes not idempotent; all open-world).
- Typed outputs derive `JsonSchema` + `Serialize`, returned via rmcp `Json<T>`
  so clients get `outputSchema` and `structuredContent` (plus text fallback).
- Errors: SEP-1303 — input validation, path rules, HTTP/API failures, size
  caps, and timeouts are tool execution errors (`isError: true`) with actionable
  messages for model self-correction. Unknown tool / malformed JSON-RPC remain
  protocol errors. Never echo secrets, raw URLs, or response bodies.
- Bounded responses: read cap 5 MiB, write cap 50 MiB, timeouts, no redirects.

### Security (local server + API client)
- Treat the binary as trusted local code (stdio peers share the trust domain);
  recommend per-server env config via OpenCode `{env:...}` rather than global
  shell exports; credentials revocable Nextcloud app password; optional
  `NEXTCLOUD_ROOT` confinement documented as a cooperative guardrail, not a
  sandbox.
- Validate all input before network calls; reject path traversal (`.`, `..`,
  NUL, duplicate slashes); percent-encode segments; HTTPS required except
  loopback; rustls certificate validation; no redirect following.
- Fail-closed writes (`If-None-Match: *` by default; etag or `*` for overwrite).
- Limit concurrency (4 in-flight requests) and HTTP timeouts as lean rate
  limiting for single-user local use.
- Logging: stderr only, metadata only (status/class), never content, paths of
  sensitive requests, credentials, or raw response bodies.
- Supply chain: committed Cargo.lock, minimal deps, `cargo audit` in CI, release
  binaries with SHA-256 checksums, README advises pinned versions.

### Not applicable in v1
- OAuth/authorization, token audience validation, CIMD/SSRF protections,
  state-handle binding, remote host isolation, HTTP origin validation, and
  per-user scopes: all for remote/multi-user servers; stdio single-user has no
  such endpoint. Documented as future work if HTTP transport is added.
