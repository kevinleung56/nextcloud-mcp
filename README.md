# nextcloud-mcp

A lean Rust MCP server for Nextcloud files over stdio. It lets an MCP client
such as OpenCode list, read, create, overwrite, upload (base64), mkdir, and
delete files in a Nextcloud account using WebDAV and a Nextcloud app password.

- MCP stdio transport only — no listening port, no HTTP server, no OAuth.
- MCP `2026-07-28` (`server/discover`, per-request `_meta`, structured output)
  and legacy `initialize` clients, via rmcp 3.17.1.
- Five Files-only tools with fail-closed writes, size caps, timeouts, and
  path validation. Version 1.0.0.
- MIT licensed.

## Install

Requires Rust 2024 edition toolchain (`cargo`) for building from source.

```sh
git clone <your-repo-url> nextcloud-mcp
cd nextcloud-mcp
cargo build --release
install -m 755 target/release/nextcloud-mcp ~/.local/bin/nextcloud-mcp
```

Release binaries are published on GitHub Releases for macOS (arm64/x86_64)
and Linux (x86_64/aarch64). Download the tarball matching your platform,
verify its `.sha256` checksum, and put `nextcloud-mcp` on your `PATH`.

```sh
shasum -a 256 -c nextcloud-mcp-<tag>-aarch64-apple-darwin.tar.gz.sha256
```

Pin the version you install and deliberately update when advisories or fixes
land.

## Environment variables

| Variable | Required | Description |
| --- | --- | --- |
| `NEXTCLOUD_HOST` | yes | Base URL, e.g. `https://cloud.example.com`. Must be `https://`; plain `http://` is accepted only for loopback (`localhost`, `127.0.0.1`, `[::1]`). No trailing slash needed. |
| `NEXTCLOUD_USER` | yes | Nextcloud username (must not contain `/`). |
| `NEXTCLOUD_PASSWORD` | yes | Nextcloud **app password** (Settings → Security → Devices & sessions). |
| `NEXTCLOUD_ROOT` | no | Optional folder prefix (e.g. `AI`). Every tool path is resolved beneath it and list results exclude anything outside it. |

## Tools

Tool definitions are sent in deterministic alphabetical order. All failures
(input validation, path errors, HTTP errors, timeouts, size limits) are
returned as MCP tool execution errors (`isError: true`) with actionable
messages, never as credential-bearing or URL-bearing errors.

| Tool | Annotations | Behavior |
| --- | --- | --- |
| `nc_list` | readOnly, idempotent, openWorld | PROPFIND depth 1. Lists entries directly in a folder, sorted by path, excluding the folder itself. Returned paths are relative to `NEXTCLOUD_ROOT`. Response capped at 8 MiB. Returns name, path, is_dir, size, content_type, etag, last_modified. |
| `nc_read` | readOnly, idempotent, openWorld | GET a file chunk via HTTP Range. Returns up to 256 KiB per call (default and maximum); use `offset` and `limit` (1–262144) to page larger files. Parses `Content-Range` to return `total_size`, `truncated`, `complete`, and `next_offset` (HTTP 416 returns an empty chunk for empty files or offsets past EOF). `complete` is true only when `offset` is 0 and `truncated` is false; a final page at nonzero `offset` is not complete. UTF-8 without NUL → `encoding: "text"`, trimming an incomplete trailing character and pointing `next_offset` at it; otherwise base64 (`encoding: "base64"`). An offset inside a multi-byte UTF-8 character may return base64; use `next_offset` to stay aligned. Do not overwrite from partial content: only overwrite when `complete` is true or you have assembled every page from offset 0; page with `next_offset` and pass the first chunk's `etag` to send `If-Match` and detect changes. |
| `nc_write` | destructive, non-idempotent, openWorld | PUT a file (≤ 10 MiB). `if_match` omitted → create-only (`If-None-Match: *`); pass an etag for safe overwrite (`If-Match`); pass `"*"` to force overwrite an existing file. `content_type` containing `;base64` decodes base64 content and strips the suffix. |
| `nc_mkdir` | non-destructive, non-idempotent, openWorld | MKCOL a folder. Fails if it already exists. |
| `nc_delete` | destructive, non-idempotent, openWorld | DELETE a file or folder. Uses Nextcloud's trash bin when enabled. |

Transport limits: HTTP connect timeout 10 s, request timeout 60 s, redirects
disabled, at most 4 concurrent Nextcloud requests, 256 KiB read chunk cap,
10 MiB write cap, PROPFIND response body cap 8 MiB. `if_match`, read `etag`,
and `content_type` are validated before sending (no empty or control-character
values). `DELETE` treats HTTP 207 multi-status as failure and reports any
inner error status codes.

## OpenCode configuration

Add a local MCP server to your OpenCode V2 config (`~/.config/opencode/opencode.json`):

```jsonc
{
  "mcp": {
    "servers": {
      "nextcloud": {
        "type": "local",
        "command": ["/Users/you/.local/bin/nextcloud-mcp"],
        "environment": {
          "NEXTCLOUD_HOST": "https://cloud.example.com",
          "NEXTCLOUD_USER": "youruser",
          "NEXTCLOUD_PASSWORD": "{env:NEXTCLOUD_APP_PASSWORD}",
          "NEXTCLOUD_ROOT": "AI"
        }
      }
    }
  }
}
```

Export the app password in your shell as `NEXTCLOUD_APP_PASSWORD` (or provide
it through your secret manager); do not put the password directly in the
config file.

## Security notes

- This is a local stdio server: it opens no network port. OpenCode spawns it
  with your user privileges, so treat the binary as trusted local software
  and install pinned releases with verified checksums.
- The Nextcloud app password is account-wide; it is not scoped to one folder.
  `NEXTCLOUD_ROOT` confines what the *tools* expose but is a cooperative
  guardrail, not a sandbox. Use a dedicated account or a least-privilege
  password where possible, and revoke the app password in Nextcloud when done.
- Pass the credential through per-server environment configuration
  (`{env:...}`), never commit it, and never export unrelated secrets in a
  shell profile inherited by MCP servers.
- HTTPS is required (rustls certificate validation), redirects are not
  followed, and errors/logs never include credentials, raw URLs, response
  bodies, or file content.
- Review the tool list after upgrades; tool descriptions are model-visible
  input and should stay limited to this server's file operations.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Live Nextcloud smoke test (ignored by default; needs a scratch folder and real
env vars — create a `mcp-smoke` folder in Nextcloud if using `NEXTCLOUD_ROOT=mcp-smoke`):

```sh
NEXTCLOUD_HOST=https://cloud.example.com \
NEXTCLOUD_USER=youruser \
NEXTCLOUD_PASSWORD=... \
NEXTCLOUD_ROOT=mcp-smoke \
cargo test --test live_nextcloud -- --ignored --nocapture
```

## License

MIT — see [LICENSE](LICENSE). Changes are recorded in [CHANGELOG.md](CHANGELOG.md).
