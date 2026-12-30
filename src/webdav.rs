use crate::config::Config;
use crate::path::{encode_path, full_path, normalize_tool_path, percent_decode};
use anyhow::{anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use quick_xml::Reader;
use quick_xml::events::{BytesRef, Event};
use reqwest::StatusCode;
use reqwest::header::{CONTENT_RANGE, CONTENT_TYPE, ETAG};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Semaphore, SemaphorePermit};

pub const READ_MAX_BYTES: usize = 256 * 1024;
pub const WRITE_MAX_BYTES: usize = 10 * 1024 * 1024;
pub const PROPFIND_MAX_BYTES: usize = 8 * 1024 * 1024;

const PROPFIND_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/><d:getcontentlength/><d:getcontenttype/><d:getetag/><d:getlastmodified/></d:prop></d:propfind>"#;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Entry {
    /// Display name of the entry (last path segment).
    pub name: String,
    /// Path relative to the configured Nextcloud root.
    pub path: String,
    /// True when the entry is a folder.
    pub is_dir: bool,
    /// Size in bytes when reported by Nextcloud (usually absent for folders).
    pub size: Option<u64>,
    /// MIME type reported by Nextcloud, if any.
    pub content_type: Option<String>,
    /// ETag of the entry; pass to nc_write as if_match for safe overwrite.
    pub etag: Option<String>,
    /// Last modification timestamp string reported by Nextcloud, if any.
    pub last_modified: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Downloaded {
    pub bytes: Vec<u8>,
    pub content_type: Option<String>,
    pub etag: Option<String>,
    pub total_size: Option<u64>,
    pub truncated: bool,
    pub next_offset: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ContentRange {
    total: Option<u64>,
}

fn parse_content_range(value: &str) -> Option<ContentRange> {
    let mut parts = value.trim().splitn(2, char::is_whitespace);
    let unit = parts.next()?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (range, total) = parts.next()?.trim().split_once('/')?;
    let total = match total.trim() {
        "*" => None,
        value => Some(value.parse::<u64>().ok()?),
    };
    let range = range.trim();
    if range == "*" {
        return Some(ContentRange { total });
    }
    let (start, end) = range.split_once('-')?;
    let start = start.trim().parse::<u64>().ok()?;
    let end = end.trim().parse::<u64>().ok()?;
    if start > end || total.is_some_and(|total| end >= total) {
        return None;
    }
    Some(ContentRange { total })
}

fn trim_incomplete_utf8_suffix(bytes: &[u8]) -> usize {
    if bytes.contains(&0) {
        return bytes.len();
    }
    match std::str::from_utf8(bytes) {
        Ok(_) => bytes.len(),
        Err(err) if err.error_len().is_none() && err.valid_up_to() > 0 => err.valid_up_to(),
        Err(_) => bytes.len(),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WriteResult {
    pub status: u16,
    pub created: bool,
    pub size: usize,
    pub etag: Option<String>,
}

pub fn encode_read_content(bytes: &[u8]) -> (String, &'static str) {
    if std::str::from_utf8(bytes).is_ok() && !bytes.contains(&0) {
        (String::from_utf8_lossy(bytes).into_owned(), "text")
    } else {
        (STANDARD.encode(bytes), "base64")
    }
}

fn is_base64_content_type(content_type: Option<&str>) -> bool {
    content_type
        .map(|ct| ct.to_ascii_lowercase().contains(";base64"))
        .unwrap_or(false)
}

pub fn check_write_content_len(
    content_len: usize,
    content_type: Option<&str>,
) -> anyhow::Result<()> {
    let max = if is_base64_content_type(content_type) {
        (WRITE_MAX_BYTES / 3) * 4 + 4
    } else {
        WRITE_MAX_BYTES
    };
    if content_len > max {
        bail!("content exceeds the 10 MiB write limit");
    }
    Ok(())
}

pub fn decode_write_content(
    content: &str,
    content_type: Option<&str>,
) -> anyhow::Result<(Vec<u8>, Option<String>)> {
    let is_base64 = is_base64_content_type(content_type);
    if !is_base64 {
        return Ok((
            content.as_bytes().to_vec(),
            content_type.map(str::to_string),
        ));
    }
    let bytes = STANDARD
        .decode(content)
        .map_err(|_| anyhow!("content is not valid base64"))?;
    let cleaned = content_type.map(|ct| {
        let lower = ct.to_ascii_lowercase();
        if let Some(idx) = lower.find(";base64") {
            let mut s = String::new();
            s.push_str(&ct[..idx]);
            s.push_str(&ct[idx + ";base64".len()..]);
            s.trim().trim_end_matches(';').trim().to_string()
        } else {
            ct.trim().to_string()
        }
    });
    let cleaned = cleaned.filter(|s| !s.is_empty());
    Ok((bytes, cleaned))
}

pub fn if_match_header(if_match: Option<&str>) -> (&'static str, &str) {
    match if_match {
        None => ("if-none-match", "*"),
        Some("*") => ("if-match", "*"),
        Some(value) => ("if-match", value),
    }
}

#[derive(Default)]
struct PendingEntry {
    href: Option<String>,
    is_dir: bool,
    size: Option<String>,
    content_type: Option<String>,
    etag: Option<String>,
    last_modified: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Href,
    Size,
    ContentType,
    Etag,
    LastModified,
}

fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

fn append_text(pending: &mut PendingEntry, field: Option<Field>, text: &str) {
    let target = match field {
        Some(Field::Href) => &mut pending.href,
        Some(Field::Size) => &mut pending.size,
        Some(Field::ContentType) => &mut pending.content_type,
        Some(Field::Etag) => &mut pending.etag,
        Some(Field::LastModified) => &mut pending.last_modified,
        None => return,
    };
    target.get_or_insert_with(String::new).push_str(text);
}

fn append_ref(pending: &mut PendingEntry, field: Option<Field>, r: &BytesRef<'_>) {
    let name: &str = r.as_ref();
    let text = match name {
        "amp" => "&".to_string(),
        "lt" => "<".to_string(),
        "gt" => ">".to_string(),
        "quot" => "\"".to_string(),
        "apos" => "'".to_string(),
        _ => match r.resolve_char_ref() {
            Ok(Some(ch)) => ch.to_string(),
            _ => format!("&{name};"),
        },
    };
    append_text(pending, field, &text);
}

fn finish_entry(
    pending: PendingEntry,
    base_path: &str,
    root: &str,
    requested_path: &str,
    out: &mut Vec<Entry>,
    hrefs_seen: &mut usize,
    matched_prefix: &mut bool,
) {
    let Some(href) = pending.href else {
        return;
    };
    let href = href.trim();
    if href.is_empty() {
        return;
    }
    *hrefs_seen += 1;
    let decoded = percent_decode(href);
    let Some(rest) = decoded.strip_prefix(base_path) else {
        return;
    };
    *matched_prefix = true;
    let account_path = rest.trim_end_matches('/').to_string();
    if account_path.is_empty() {
        return;
    }
    if !root.is_empty() && account_path != root && !account_path.starts_with(&format!("{root}/")) {
        return;
    }
    let path = if root.is_empty() {
        account_path
    } else {
        account_path
            .strip_prefix(root)
            .unwrap_or("")
            .trim_start_matches('/')
            .to_string()
    };
    if path.is_empty() || path == requested_path {
        return;
    }
    let name = path.rsplit('/').next().unwrap_or(&path).to_string();
    let trim_opt = |v: Option<String>| v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    out.push(Entry {
        name,
        path,
        is_dir: pending.is_dir,
        size: pending.size.as_deref().and_then(|s| s.trim().parse().ok()),
        content_type: trim_opt(pending.content_type),
        etag: trim_opt(pending.etag),
        last_modified: trim_opt(pending.last_modified),
    });
}

pub fn parse_multistatus(
    xml: &str,
    base_path: &str,
    root: &str,
    requested_path: &str,
) -> anyhow::Result<Vec<Entry>> {
    let mut reader = Reader::from_str(xml);
    let mut entries = Vec::new();
    let mut pending = PendingEntry::default();
    let mut field: Option<Field> = None;
    let mut hrefs_seen = 0usize;
    let mut matched_prefix = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let name = e.name();
                match local(name.as_ref()) {
                    "response" => {
                        pending = PendingEntry::default();
                        field = None;
                    }
                    "collection" => pending.is_dir = true,
                    "href" => field = Some(Field::Href),
                    "getcontentlength" => field = Some(Field::Size),
                    "getcontenttype" => field = Some(Field::ContentType),
                    "getetag" => field = Some(Field::Etag),
                    "getlastmodified" => field = Some(Field::LastModified),
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => {
                let name = e.name();
                if local(name.as_ref()) == "collection" {
                    pending.is_dir = true;
                }
            }
            Ok(Event::End(e)) => {
                let name = e.name();
                match local(name.as_ref()) {
                    "response" => {
                        finish_entry(
                            std::mem::take(&mut pending),
                            base_path,
                            root,
                            requested_path,
                            &mut entries,
                            &mut hrefs_seen,
                            &mut matched_prefix,
                        );
                        field = None;
                    }
                    "href" | "getcontentlength" | "getcontenttype" | "getetag"
                    | "getlastmodified" => field = None,
                    _ => {}
                }
            }
            Ok(Event::Text(e)) => {
                let text = e.xml10_content();
                append_text(&mut pending, field, &text);
            }
            Ok(Event::GeneralRef(e)) => append_ref(&mut pending, field, &e),
            Ok(Event::CData(e)) => {
                let text = e.into_inner();
                append_text(&mut pending, field, &text);
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(_) => bail!("invalid WebDAV XML response"),
        }
    }

    if hrefs_seen > 0 && !matched_prefix {
        bail!(
            "Nextcloud returned folder listings that do not match NEXTCLOUD_USER; check that NEXTCLOUD_USER matches this account's Nextcloud user ID"
        );
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(entries)
}

pub struct WebDavClient {
    http: reqwest::Client,
    base_url: String,
    base_path: String,
    user: String,
    password: String,
    root: String,
    semaphore: Arc<Semaphore>,
}

impl WebDavClient {
    pub fn new(config: &Config) -> anyhow::Result<Self> {
        Self::with_timeouts(config, Duration::from_secs(10), Duration::from_secs(60))
    }

    pub fn with_timeouts(
        config: &Config,
        connect_timeout: Duration,
        request_timeout: Duration,
    ) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(connect_timeout)
            .timeout(request_timeout)
            .build()
            .map_err(|_| anyhow!("failed to build HTTP client"))?;
        Ok(Self {
            http,
            base_url: config.dav_base(),
            base_path: format!("/remote.php/dav/files/{}/", config.user),
            user: config.user.clone(),
            password: config.password.clone(),
            root: config.root.clone(),
            semaphore: Arc::new(Semaphore::new(4)),
        })
    }

    fn url_for(&self, path: &str, collection: bool) -> String {
        let full = full_path(&self.root, path);
        let mut url = format!("{}{}", self.base_url, encode_path(&full));
        if collection && !url.ends_with('/') {
            url.push('/');
        }
        url
    }

    async fn permit(&self) -> anyhow::Result<SemaphorePermit<'_>> {
        self.semaphore
            .acquire()
            .await
            .map_err(|_| anyhow!("request concurrency limit closed"))
    }

    pub async fn list(&self, path: &str) -> anyhow::Result<Vec<Entry>> {
        let path = normalize_tool_path(path, true).map_err(|e| anyhow!("invalid path: {e}"))?;
        let _permit = self.permit().await?;
        let method = reqwest::Method::from_bytes(b"PROPFIND").expect("valid method");
        let response = self
            .http
            .request(method, self.url_for(&path, true))
            .basic_auth(&self.user, Some(&self.password))
            .header("Depth", "1")
            .header(CONTENT_TYPE, "application/xml; charset=utf-8")
            .body(PROPFIND_BODY)
            .send()
            .await
            .map_err(net_error)?;
        if response.status() != StatusCode::MULTI_STATUS {
            return Err(status_error(response.status(), Op::Generic));
        }
        let mut response = response;
        let bytes = read_body_limited(
            &mut response,
            PROPFIND_MAX_BYTES,
            "folder listing exceeds the 8 MiB limit",
        )
        .await?;
        let body = String::from_utf8(bytes).map_err(|_| anyhow!("invalid WebDAV XML response"))?;
        parse_multistatus(&body, &self.base_path, &self.root, &path)
    }

    pub async fn read(&self, path: &str) -> anyhow::Result<Downloaded> {
        self.read_range(path, 0, READ_MAX_BYTES).await
    }

    pub async fn read_range(
        &self,
        path: &str,
        offset: u64,
        limit: usize,
    ) -> anyhow::Result<Downloaded> {
        self.read_range_with_etag(path, offset, limit, None).await
    }

    pub async fn read_range_with_etag(
        &self,
        path: &str,
        offset: u64,
        limit: usize,
        etag: Option<&str>,
    ) -> anyhow::Result<Downloaded> {
        if limit == 0 || limit > READ_MAX_BYTES {
            bail!("limit must be between 1 and 262144 bytes (256 KiB)");
        }
        let path = normalize_tool_path(path, false).map_err(|e| anyhow!("invalid path: {e}"))?;
        let _permit = self.permit().await?;
        let end = offset.saturating_add(limit as u64).saturating_sub(1);
        let mut request = self
            .http
            .get(self.url_for(&path, false))
            .basic_auth(&self.user, Some(&self.password))
            .header("range", format!("bytes={offset}-{end}"));
        if let Some(etag) = etag {
            request = request.header("if-match", etag);
        }
        let mut response = request.send().await.map_err(net_error)?;
        let status = response.status();
        let content_type = header_string(&response, CONTENT_TYPE);
        let etag = header_string(&response, ETAG);
        let content_range =
            header_string(&response, CONTENT_RANGE).and_then(|value| parse_content_range(&value));
        if status == StatusCode::RANGE_NOT_SATISFIABLE {
            return Ok(Downloaded {
                bytes: Vec::new(),
                content_type,
                etag,
                total_size: content_range.and_then(|range| range.total),
                truncated: false,
                next_offset: None,
            });
        }
        if !status.is_success() {
            return Err(status_error(status, Op::Read));
        }
        if offset > 0 && status == StatusCode::OK {
            bail!("Nextcloud ignored the Range request for offset reads");
        }
        let mut bytes =
            read_body_limited(&mut response, limit, "file exceeds the 256 KiB read limit").await?;
        if status == StatusCode::PARTIAL_CONTENT {
            let raw_len = bytes.len();
            let trim_len = trim_incomplete_utf8_suffix(&bytes);
            bytes.truncate(trim_len);
            let total_size = content_range.and_then(|range| range.total);
            let more = match total_size {
                Some(total) => offset.saturating_add(bytes.len() as u64) < total,
                None => raw_len > trim_len || raw_len >= limit,
            };
            Ok(Downloaded {
                bytes,
                content_type,
                etag,
                total_size,
                truncated: more,
                next_offset: more.then_some(offset.saturating_add(trim_len as u64)),
            })
        } else {
            let total_size = Some(bytes.len() as u64);
            Ok(Downloaded {
                bytes,
                content_type,
                etag,
                total_size,
                truncated: false,
                next_offset: None,
            })
        }
    }

    pub async fn write(
        &self,
        path: &str,
        bytes: Vec<u8>,
        content_type: Option<&str>,
        if_match: Option<&str>,
    ) -> anyhow::Result<WriteResult> {
        let path = normalize_tool_path(path, false).map_err(|e| anyhow!("invalid path: {e}"))?;
        let size = bytes.len();
        if size > WRITE_MAX_BYTES {
            bail!("content exceeds the 10 MiB write limit");
        }
        let _permit = self.permit().await?;
        let (header_name, header_value) = if_match_header(if_match);
        let mut request = self
            .http
            .put(self.url_for(&path, false))
            .basic_auth(&self.user, Some(&self.password))
            .header(header_name, header_value);
        if let Some(content_type) = content_type {
            request = request.header(CONTENT_TYPE, content_type);
        }
        let response = request.body(bytes).send().await.map_err(net_error)?;
        let status = response.status();
        if !status.is_success() {
            return Err(status_error(status, Op::Write));
        }
        Ok(WriteResult {
            status: status.as_u16(),
            created: status == StatusCode::CREATED,
            size,
            etag: header_string(&response, ETAG),
        })
    }

    pub async fn mkdir(&self, path: &str) -> anyhow::Result<()> {
        let path = normalize_tool_path(path, false).map_err(|e| anyhow!("invalid path: {e}"))?;
        let _permit = self.permit().await?;
        let method = reqwest::Method::from_bytes(b"MKCOL").expect("valid method");
        let response = self
            .http
            .request(method, self.url_for(&path, true))
            .basic_auth(&self.user, Some(&self.password))
            .send()
            .await
            .map_err(net_error)?;
        if response.status() != StatusCode::CREATED {
            return Err(status_error(response.status(), Op::Mkdir));
        }
        Ok(())
    }

    pub async fn delete(&self, path: &str) -> anyhow::Result<()> {
        let path = normalize_tool_path(path, false).map_err(|e| anyhow!("invalid path: {e}"))?;
        let _permit = self.permit().await?;
        let mut response = self
            .http
            .delete(self.url_for(&path, false))
            .basic_auth(&self.user, Some(&self.password))
            .send()
            .await
            .map_err(net_error)?;
        let status = response.status();
        if matches!(status.as_u16(), 200 | 204) {
            return Ok(());
        }
        if status == StatusCode::MULTI_STATUS {
            let body = read_body_limited(
                &mut response,
                PROPFIND_MAX_BYTES,
                "delete response exceeds the 8 MiB limit",
            )
            .await?;
            let xml = String::from_utf8_lossy(&body);
            let codes = multistatus_status_codes(&xml);
            if codes.is_empty() {
                bail!("delete failed (HTTP 207 multi-status)");
            }
            let list = codes
                .iter()
                .map(u16::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            bail!("delete failed (HTTP {list})");
        }
        Err(status_error(status, Op::Generic))
    }
}

fn multistatus_status_codes(xml: &str) -> Vec<u16> {
    let mut reader = Reader::from_str(xml);
    let mut in_status = false;
    let mut text = String::new();
    let mut codes = Vec::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) if local(e.name().as_ref()) == "status" => {
                in_status = true;
                text.clear();
            }
            Ok(Event::Text(e)) if in_status => text.push_str(&e.xml10_content()),
            Ok(Event::End(e)) if local(e.name().as_ref()) == "status" => {
                in_status = false;
                if let Some(code) = text
                    .split_whitespace()
                    .nth(1)
                    .and_then(|token| token.parse::<u16>().ok())
                {
                    codes.push(code);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    codes.sort_unstable();
    codes.dedup();
    codes
}

async fn read_body_limited(
    response: &mut reqwest::Response,
    max: usize,
    error_message: &str,
) -> anyhow::Result<Vec<u8>> {
    if let Some(len) = response.content_length()
        && len > max as u64
    {
        bail!("{error_message}");
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(net_error)? {
        if bytes.len() + chunk.len() > max {
            bail!("{error_message}");
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn header_string(
    response: &reqwest::Response,
    name: reqwest::header::HeaderName,
) -> Option<String> {
    response
        .headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn net_error(err: reqwest::Error) -> anyhow::Error {
    if err.is_timeout() {
        anyhow!("Nextcloud request timed out")
    } else if err.is_connect() {
        anyhow!("could not connect to Nextcloud")
    } else {
        anyhow!("Nextcloud request failed")
    }
}

#[derive(Clone, Copy)]
enum Op {
    Generic,
    Read,
    Write,
    Mkdir,
}

fn status_error(status: StatusCode, op: Op) -> anyhow::Error {
    match status.as_u16() {
        401 | 403 => anyhow!(
            "Nextcloud authentication or permission failed (HTTP {})",
            status.as_u16()
        ),
        404 => anyhow!("file or folder not found (HTTP 404)"),
        405 if matches!(op, Op::Mkdir) => {
            anyhow!("folder already exists or operation not allowed (HTTP 405)")
        }
        409 if matches!(op, Op::Write) => {
            anyhow!("parent folder does not exist or path conflicts (HTTP 409)")
        }
        409 if matches!(op, Op::Mkdir) => anyhow!("parent folder does not exist (HTTP 409)"),
        412 if matches!(op, Op::Read) => {
            anyhow!("precondition failed (HTTP 412): file changed or etag does not match")
        }
        412 => anyhow!(
            "precondition failed (HTTP 412): file may already exist, be missing, or have a different etag"
        ),
        423 => anyhow!("file is locked (HTTP 423)"),
        507 => anyhow!("insufficient storage (HTTP 507)"),
        code => anyhow!("Nextcloud returned HTTP {code}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = r#"<?xml version="1.0"?>
<d:multistatus xmlns:d="DAV:">
  <d:response>
    <d:href>/remote.php/dav/files/alice/AI/</d:href>
    <d:propstat>
      <d:prop>
        <d:resourcetype><d:collection/></d:resourcetype>
      </d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
  <d:response>
    <d:href>/remote.php/dav/files/alice/AI/My%20Doc.md</d:href>
    <d:propstat>
      <d:prop>
        <d:getcontentlength>12</d:getcontentlength>
        <d:getcontenttype>text/markdown</d:getcontenttype>
        <d:getetag>&quot;abc&quot;</d:getetag>
        <d:getlastmodified>Wed, 30 Dec 2026 00:00:00 GMT</d:getlastmodified>
      </d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
  <d:response>
    <d:href>/remote.php/dav/files/alice/AI/sub/</d:href>
    <d:propstat>
      <d:prop>
        <d:resourcetype><d:collection/></d:resourcetype>
      </d:prop>
    </d:propstat>
  </d:response>
  <d:response>
    <d:href>/remote.php/dav/files/alice/Other/x.txt</d:href>
    <d:propstat>
      <d:prop>
        <d:getcontentlength>1</d:getcontentlength>
      </d:prop>
    </d:propstat>
  </d:response>
</d:multistatus>"#;

    #[test]
    fn parses_propfind_multistatus_relative_to_root() {
        let entries = parse_multistatus(FIXTURE, "/remote.php/dav/files/alice/", "AI", "").unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].path, "My Doc.md");
        assert_eq!(entries[0].name, "My Doc.md");
        assert!(!entries[0].is_dir);
        assert_eq!(entries[0].size, Some(12));
        assert_eq!(entries[0].content_type.as_deref(), Some("text/markdown"));
        assert_eq!(entries[0].etag.as_deref(), Some("\"abc\""));
        assert_eq!(
            entries[0].last_modified.as_deref(),
            Some("Wed, 30 Dec 2026 00:00:00 GMT")
        );
        assert_eq!(entries[1].path, "sub");
        assert_eq!(entries[1].name, "sub");
        assert!(entries[1].is_dir);

        let sub_fixture = r#"<d:multistatus xmlns:d="DAV:">
  <d:response><d:href>/remote.php/dav/files/alice/AI/sub/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat></d:response>
  <d:response><d:href>/remote.php/dav/files/alice/AI/sub/child.txt</d:href><d:propstat><d:prop><d:getcontentlength>3</d:getcontentlength></d:prop></d:propstat></d:response>
</d:multistatus>"#;
        let sub =
            parse_multistatus(sub_fixture, "/remote.php/dav/files/alice/", "AI", "sub").unwrap();
        assert_eq!(sub.len(), 1);
        assert_eq!(sub[0].path, "sub/child.txt");
        assert_eq!(sub[0].name, "child.txt");
    }

    #[test]
    fn errors_when_no_href_matches_configured_user_prefix() {
        let fixture = r#"<d:multistatus xmlns:d="DAV:">
  <d:response>
    <d:href>/remote.php/dav/files/Alice/AI/</d:href>
    <d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat>
  </d:response>
</d:multistatus>"#;
        let err = parse_multistatus(fixture, "/remote.php/dav/files/alice/", "AI", "")
            .unwrap_err()
            .to_string();
        assert!(err.contains("NEXTCLOUD_USER"), "unexpected error: {err}");
    }

    #[test]
    fn accepts_empty_folder_when_self_href_matches_prefix() {
        let fixture = r#"<d:multistatus xmlns:d="DAV:">
  <d:response>
    <d:href>/remote.php/dav/files/alice/AI/</d:href>
    <d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat>
  </d:response>
</d:multistatus>"#;
        let entries = parse_multistatus(fixture, "/remote.php/dav/files/alice/", "AI", "").unwrap();
        assert!(entries.is_empty());
    }

    #[test]
    fn entry_schema_has_field_descriptions() {
        let schema = serde_json::to_value(schemars::schema_for!(Entry)).unwrap();
        for field in [
            "name",
            "path",
            "is_dir",
            "size",
            "content_type",
            "etag",
            "last_modified",
        ] {
            assert!(
                schema["properties"][field]["description"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty()),
                "missing schema description for {field}"
            );
        }
    }

    #[test]
    fn encodes_read_content_as_text_or_base64() {
        assert_eq!(encode_read_content(b"hello"), ("hello".into(), "text"));
        let invalid = [0xff, 0xfe];
        assert_eq!(encode_read_content(&invalid).1, "base64");
        assert_eq!(encode_read_content(b"a\0b").1, "base64");
        assert_eq!(encode_read_content(b"a\0b").0, "YQBi");
    }

    #[test]
    fn decodes_write_content_and_strips_base64_type() {
        assert_eq!(
            decode_write_content("hello", None).unwrap(),
            (b"hello".to_vec(), None)
        );
        assert_eq!(
            decode_write_content("aGVsbG8=", Some("text/plain;base64")).unwrap(),
            (b"hello".to_vec(), Some("text/plain".into()))
        );
        assert!(decode_write_content("not base64!", Some("text/plain;base64")).is_err());
    }

    #[test]
    fn checks_encoded_write_size_before_decode() {
        assert!(check_write_content_len(WRITE_MAX_BYTES, None).is_ok());
        assert!(
            check_write_content_len(WRITE_MAX_BYTES + 1, None)
                .unwrap_err()
                .to_string()
                .contains("10 MiB")
        );
        let max_b64 = (WRITE_MAX_BYTES / 3) * 4 + 4;
        assert!(check_write_content_len(max_b64, Some("application/octet-stream;base64")).is_ok());
        assert!(
            check_write_content_len(max_b64 + 1, Some("application/octet-stream;base64")).is_err()
        );
    }

    #[test]
    fn selects_if_match_headers() {
        assert_eq!(if_match_header(None), ("if-none-match", "*"));
        assert_eq!(if_match_header(Some("*")), ("if-match", "*"));
        assert_eq!(if_match_header(Some("\"abc\"")), ("if-match", "\"abc\""));
    }
}
