use crate::path::normalize_tool_path;
use crate::webdav::{
    Entry, READ_MAX_BYTES, WebDavClient, check_write_content_len, decode_write_content,
    encode_read_content,
};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{Json, ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListParams {
    /// Folder path relative to the configured Nextcloud root. Omit or use an empty string for the root folder.
    #[serde(default)]
    pub path: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ReadParams {
    /// File path relative to the configured Nextcloud root.
    pub path: String,
    /// Byte offset to start reading from. Defaults to 0; use next_offset from a previous read to continue. An offset inside a multi-byte UTF-8 character may return that chunk as base64.
    #[serde(default)]
    pub offset: Option<u64>,
    /// Maximum number of bytes to return (1 to 262144; default 262144 = 256 KiB).
    #[serde(default)]
    pub limit: Option<usize>,
    /// Optional ETag from a previous read of the same file; sent as If-Match so reads fail if the file changes.
    #[serde(default)]
    pub etag: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct WriteParams {
    /// File path relative to the configured Nextcloud root.
    pub path: String,
    /// UTF-8 text, or base64 text when content_type includes ";base64".
    pub content: String,
    /// Optional MIME type. Include ";base64" to decode content as base64 (the suffix is stripped before storing).
    #[serde(default)]
    pub content_type: Option<String>,
    /// Overwrite guard. Omit to create only (fails if the file exists). Pass an etag from nc_read/nc_write
    /// for a safe overwrite, or "*" to force overwrite an existing file (fails if it does not exist).
    #[serde(default)]
    pub if_match: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MkdirParams {
    /// Folder path to create, relative to the configured Nextcloud root.
    pub path: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DeleteParams {
    /// File or folder path to delete, relative to the configured Nextcloud root.
    pub path: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ListOutput {
    /// Entries directly inside the requested folder, sorted by path, excluding the folder itself.
    pub entries: Vec<Entry>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ReadOutput {
    /// Normalized path relative to the configured Nextcloud root.
    pub path: String,
    /// MIME type reported by Nextcloud, if any.
    pub content_type: Option<String>,
    /// ETag of the file as read; pass this as if_match to nc_write for a safe overwrite.
    pub etag: Option<String>,
    /// Total file size in bytes when reported by Nextcloud (from Content-Range or a full response).
    pub total_size: Option<u64>,
    /// True when more bytes remain after this chunk; this is not the whole file.
    pub truncated: bool,
    /// True only when this response holds the entire file (offset is 0 and truncated is false).
    pub complete: bool,
    /// Byte offset to pass as offset to nc_read for the next chunk when truncated.
    pub next_offset: Option<u64>,
    /// Byte offset where this chunk starts.
    pub offset: u64,
    /// Decoded chunk size in bytes.
    pub size: usize,
    /// "text" for UTF-8 text content, or "base64" for binary content.
    pub encoding: String,
    /// File content encoded according to `encoding`.
    pub content: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct WriteOutput {
    /// Normalized path relative to the configured Nextcloud root.
    pub path: String,
    /// True when a new file was created, false when an existing file was overwritten.
    pub created: bool,
    /// Number of bytes written.
    pub size: usize,
    /// ETag returned after the write, if any.
    pub etag: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct PathOkOutput {
    /// Normalized path relative to the configured Nextcloud root.
    pub path: String,
    /// Always true when the operation succeeds.
    pub ok: bool,
}

#[derive(Clone)]
pub struct NextcloudMcp {
    client: Arc<WebDavClient>,
}

impl NextcloudMcp {
    pub fn new(client: WebDavClient) -> Self {
        Self {
            client: Arc::new(client),
        }
    }
}

#[tool_router]
impl NextcloudMcp {
    #[tool(
        name = "nc_list",
        title = "List Nextcloud folder",
        description = "List files and folders directly inside a Nextcloud folder. Paths are relative to the configured root; omit path for the root. Returns entries sorted by path, excluding the folder itself.",
        annotations(
            title = "List Nextcloud folder",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn nc_list(
        &self,
        Parameters(params): Parameters<ListParams>,
    ) -> Result<Json<ListOutput>, String> {
        let entries = self
            .client
            .list(&params.path)
            .await
            .map_err(|e| e.to_string())?;
        Ok(Json(ListOutput { entries }))
    }

    #[tool(
        name = "nc_read",
        title = "Read Nextcloud file",
        description = "Read a chunk of a file from Nextcloud (default/max 256 KiB per call). Check total_size, truncated, and complete: complete is true only when this response holds the entire file. Do NOT overwrite with nc_write using partial content (that would truncate the file). Only overwrite when complete is true or you have assembled every page from offset 0; continue from offset=next_offset and pass the first chunk's etag so paging fails if the file changes. Text chunks are returned as UTF-8 text (trailing split characters are deferred to next_offset); binary chunks as base64. Use the etag as if_match for safe nc_write overwrites only after a complete read or full assembly.",
        annotations(
            title = "Read Nextcloud file",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn nc_read(
        &self,
        Parameters(params): Parameters<ReadParams>,
    ) -> Result<Json<ReadOutput>, String> {
        let path =
            normalize_tool_path(&params.path, false).map_err(|e| format!("invalid path: {e}"))?;
        let offset = params.offset.unwrap_or(0);
        let limit = params.limit.unwrap_or(READ_MAX_BYTES);
        validate_read_limit(limit)?;
        let etag = params.etag.as_deref();
        validate_read_etag(etag)?;
        let downloaded = self
            .client
            .read_range_with_etag(&path, offset, limit, etag)
            .await
            .map_err(|e| e.to_string())?;
        let size = downloaded.bytes.len();
        let (content, encoding) = encode_read_content(&downloaded.bytes);
        Ok(Json(ReadOutput {
            path,
            content_type: downloaded.content_type,
            etag: downloaded.etag,
            total_size: downloaded.total_size,
            truncated: downloaded.truncated,
            complete: read_complete(offset, downloaded.truncated),
            next_offset: downloaded.next_offset,
            offset,
            size,
            encoding: encoding.to_string(),
            content,
        }))
    }

    #[tool(
        name = "nc_write",
        title = "Write Nextcloud file",
        description = "Create or overwrite a Nextcloud file (max 10 MiB). Writes are create-only by default and fail with HTTP 412 if the file exists. To overwrite, pass the current etag as if_match, or \"*\" to force overwrite. Use content_type like \"image/png;base64\" for base64 binary content.",
        annotations(
            title = "Write Nextcloud file",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    async fn nc_write(
        &self,
        Parameters(params): Parameters<WriteParams>,
    ) -> Result<Json<WriteOutput>, String> {
        let path =
            normalize_tool_path(&params.path, false).map_err(|e| format!("invalid path: {e}"))?;
        validate_if_match(params.if_match.as_deref())?;
        validate_content_type(params.content_type.as_deref())?;
        check_write_content_len(params.content.len(), params.content_type.as_deref())
            .map_err(|e| e.to_string())?;
        let (bytes, content_type) =
            decode_write_content(&params.content, params.content_type.as_deref())
                .map_err(|e| e.to_string())?;
        let result = self
            .client
            .write(
                &path,
                bytes,
                content_type.as_deref(),
                params.if_match.as_deref(),
            )
            .await
            .map_err(|e| e.to_string())?;
        Ok(Json(WriteOutput {
            path,
            created: result.created,
            size: result.size,
            etag: result.etag,
        }))
    }

    #[tool(
        name = "nc_mkdir",
        title = "Create Nextcloud folder",
        description = "Create a folder in Nextcloud. Fails if the folder already exists.",
        annotations(
            title = "Create Nextcloud folder",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    async fn nc_mkdir(
        &self,
        Parameters(params): Parameters<MkdirParams>,
    ) -> Result<Json<PathOkOutput>, String> {
        let path =
            normalize_tool_path(&params.path, false).map_err(|e| format!("invalid path: {e}"))?;
        self.client.mkdir(&path).await.map_err(|e| e.to_string())?;
        Ok(Json(PathOkOutput { path, ok: true }))
    }

    #[tool(
        name = "nc_delete",
        title = "Delete Nextcloud file or folder",
        description = "Delete a file or folder in Nextcloud. Nextcloud moves items to the trash bin when enabled; otherwise deletion is permanent.",
        annotations(
            title = "Delete Nextcloud file or folder",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    async fn nc_delete(
        &self,
        Parameters(params): Parameters<DeleteParams>,
    ) -> Result<Json<PathOkOutput>, String> {
        let path =
            normalize_tool_path(&params.path, false).map_err(|e| format!("invalid path: {e}"))?;
        self.client.delete(&path).await.map_err(|e| e.to_string())?;
        Ok(Json(PathOkOutput { path, ok: true }))
    }
}

#[tool_handler(
    name = "nextcloud-mcp",
    version = "1.0.0",
    instructions = "Use nc_list to inspect folders, nc_read to fetch a file with its etag, nc_write to create or safely overwrite files, nc_mkdir to create folders, and nc_delete to remove files. nc_read may return partial chunks (truncated=true): never overwrite a file from partial content; only overwrite when complete=true or you have assembled every page from offset 0, and continue with next_offset and the first etag for consistent paging. Paths are relative to the configured Nextcloud root; prefer safe etag-based overwrites over if_match=\"*\"."
)]
impl ServerHandler for NextcloudMcp {}

fn validate_etag_header(field: &str, value: Option<&str>) -> Result<(), String> {
    let Some(value) = value else {
        return Ok(());
    };
    if value.trim().is_empty() {
        return Err(format!(
            "{field} must be an ETag or \"*\"; omit it to use the default"
        ));
    }
    if value.chars().any(char::is_control) {
        return Err(format!(
            "{field} must not contain control characters or newlines"
        ));
    }
    if value.trim() != value {
        return Err(format!(
            "{field} must not have leading or trailing whitespace"
        ));
    }
    if reqwest::header::HeaderValue::from_str(value).is_err() {
        return Err(format!(
            "{field} contains characters not allowed in an HTTP header"
        ));
    }
    Ok(())
}

fn validate_if_match(if_match: Option<&str>) -> Result<(), String> {
    validate_etag_header("if_match", if_match)
}

fn validate_read_etag(etag: Option<&str>) -> Result<(), String> {
    validate_etag_header("etag", etag)
}

fn read_complete(offset: u64, truncated: bool) -> bool {
    offset == 0 && !truncated
}

fn validate_read_limit(limit: usize) -> Result<(), String> {
    if limit == 0 || limit > READ_MAX_BYTES {
        return Err(format!(
            "limit must be between 1 and {READ_MAX_BYTES} bytes (256 KiB)"
        ));
    }
    Ok(())
}

fn validate_content_type(content_type: Option<&str>) -> Result<(), String> {
    let Some(value) = content_type else {
        return Ok(());
    };
    if value.trim().is_empty() {
        return Err("content_type must not be empty".into());
    }
    if value.chars().any(char::is_control) {
        return Err("content_type must not contain control characters or newlines".into());
    }
    if reqwest::header::HeaderValue::from_str(value).is_err() {
        return Err("content_type contains characters not allowed in an HTTP header".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_if_match_and_content_type() {
        assert!(validate_if_match(None).is_ok());
        assert!(validate_if_match(Some("\"abc\"")).is_ok());
        assert!(validate_if_match(Some("*")).is_ok());
        let empty = validate_if_match(Some("")).unwrap_err();
        assert!(empty.contains("if_match"), "unexpected message: {empty}");
        assert!(validate_if_match(Some("   ")).is_err());
        let control = validate_if_match(Some("\"a\"\r\nX: y")).unwrap_err();
        assert!(control.contains("control"), "unexpected message: {control}");
        assert!(validate_if_match(Some(" \"abc\"")).is_err());
        assert!(validate_if_match(Some("\"é\"")).is_err());

        assert!(validate_content_type(None).is_ok());
        assert!(validate_content_type(Some("text/plain;base64")).is_ok());
        let control = validate_content_type(Some("text/plain\r\nX: y")).unwrap_err();
        assert!(control.contains("control"), "unexpected message: {control}");
        assert!(validate_content_type(Some("text/é")).is_err());
        assert!(validate_content_type(Some("")).is_err());
    }

    #[test]
    fn validates_read_limit() {
        assert!(validate_read_limit(1).is_ok());
        assert!(validate_read_limit(READ_MAX_BYTES).is_ok());
        assert!(validate_read_limit(0).is_err());
        assert!(validate_read_limit(READ_MAX_BYTES + 1).is_err());
    }

    #[test]
    fn complete_is_false_for_final_page_at_nonzero_offset() {
        assert!(read_complete(0, false));
        assert!(!read_complete(0, true));
        assert!(!read_complete(10, false));
        assert!(!read_complete(10, true));
    }
}
