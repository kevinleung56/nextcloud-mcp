use nextcloud_mcp::config::Config;
use nextcloud_mcp::webdav::{
    PROPFIND_MAX_BYTES, READ_MAX_BYTES, WebDavClient, encode_read_content,
};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

const PASSWORD: &str = "s3cr3t-password-xyz";

#[derive(Debug, Clone)]
struct Request {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    auto_length: bool,
}

impl Response {
    fn new(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
            auto_length: true,
        }
    }

    fn header(mut self, key: &str, value: &str) -> Self {
        self.headers.push((key.to_string(), value.to_string()));
        self
    }

    fn body(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.body = body.into();
        self
    }

    fn no_auto_length(mut self) -> Self {
        self.auto_length = false;
        self
    }
}

struct MockServer {
    addr: SocketAddr,
    handle: Option<JoinHandle<()>>,
}

impl MockServer {
    fn start<F>(handler: F) -> Self
    where
        F: FnOnce(Request) -> Response + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept request");
            let request = read_request(&mut stream);
            let response = handler(request);
            write_response(&mut stream, response);
        });
        Self {
            addr,
            handle: Some(handle),
        }
    }

    fn url(&self) -> String {
        format!("http://{}", self.addr)
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn read_request(stream: &mut TcpStream) -> Request {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let read = stream.read(&mut chunk).unwrap_or(0);
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        let Some(header_end) = buffer.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&buffer[..header_end]).to_string();
        let mut lines = head.split("\r\n");
        let mut first = lines.next().unwrap_or("").split_whitespace();
        let method = first.next().unwrap_or("").to_string();
        let path = first.next().unwrap_or("").to_string();
        let mut headers = HashMap::new();
        for line in lines {
            if let Some((key, value)) = line.split_once(':') {
                headers.insert(key.trim().to_ascii_lowercase(), value.trim().to_string());
            }
        }
        let content_length = headers
            .get("content-length")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(0);
        let mut body = buffer[header_end + 4..].to_vec();
        while body.len() < content_length {
            let read = stream.read(&mut chunk).unwrap_or(0);
            if read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read]);
        }
        body.truncate(content_length);
        return Request {
            method,
            path,
            headers,
            body,
        };
    }
    Request {
        method: String::new(),
        path: String::new(),
        headers: HashMap::new(),
        body: Vec::new(),
    }
}

fn write_response(stream: &mut TcpStream, response: Response) {
    let reason = match response.status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        206 => "Partial Content",
        207 => "Multi-Status",
        302 => "Found",
        412 => "Precondition Failed",
        416 => "Range Not Satisfiable",
        _ => "Status",
    };
    let mut out = format!("HTTP/1.1 {} {}\r\n", response.status, reason);
    for (key, value) in &response.headers {
        out.push_str(&format!("{key}: {value}\r\n"));
    }
    if response.auto_length {
        out.push_str(&format!("Content-Length: {}\r\n", response.body.len()));
    }
    out.push_str("Connection: close\r\n\r\n");
    let _ = stream.write_all(out.as_bytes());
    let _ = stream.write_all(&response.body);
    let _ = stream.flush();
}

fn config(host: String) -> Config {
    Config {
        host,
        user: "alice".to_string(),
        password: PASSWORD.to_string(),
        root: String::new(),
    }
}

#[tokio::test]
async fn create_only_write_sends_if_none_match_and_sanitizes_412() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let captured = seen.clone();
    let server = MockServer::start(move |req| {
        captured.lock().unwrap().push(req);
        Response::new(412)
    });
    let client = WebDavClient::new(&config(server.url())).unwrap();
    let err = client
        .write("notes/a.txt", b"hi".to_vec(), Some("text/plain"), None)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("412"), "unexpected error: {err}");
    assert!(!err.contains(PASSWORD));
    assert!(!err.contains("127.0.0.1"));
    let requests = seen.lock().unwrap();
    let req = &requests[0];
    assert_eq!(req.method, "PUT");
    assert_eq!(req.path, "/remote.php/dav/files/alice/notes/a.txt");
    assert_eq!(
        req.headers.get("if-none-match").map(String::as_str),
        Some("*")
    );
    assert_eq!(
        req.headers.get("content-type").map(String::as_str),
        Some("text/plain")
    );
    assert_eq!(req.body, b"hi");
}

#[tokio::test]
async fn safe_overwrite_sends_if_match_etag() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let captured = seen.clone();
    let server = MockServer::start(move |req| {
        captured.lock().unwrap().push(req);
        Response::new(204).header("ETag", "\"def\"")
    });
    let client = WebDavClient::new(&config(server.url())).unwrap();
    let result = client
        .write("a.txt", b"new".to_vec(), None, Some("\"abc\""))
        .await
        .unwrap();
    assert_eq!(result.status, 204);
    assert!(!result.created);
    assert_eq!(result.etag.as_deref(), Some("\"def\""));
    let requests = seen.lock().unwrap();
    assert_eq!(
        requests[0].headers.get("if-match").map(String::as_str),
        Some("\"abc\"")
    );
}

#[tokio::test]
async fn forced_overwrite_sends_if_match_star() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let captured = seen.clone();
    let server = MockServer::start(move |req| {
        captured.lock().unwrap().push(req);
        Response::new(412)
    });
    let client = WebDavClient::new(&config(server.url())).unwrap();
    let err = client
        .write("missing.txt", b"x".to_vec(), None, Some("*"))
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("precondition failed"),
        "unexpected error: {err}"
    );
    assert!(err.contains("412"), "unexpected error: {err}");
    let requests = seen.lock().unwrap();
    assert_eq!(
        requests[0].headers.get("if-match").map(String::as_str),
        Some("*")
    );
}

#[tokio::test]
async fn mkdir_existing_maps_to_actionable_error() {
    let server = MockServer::start(|_| Response::new(405));
    let client = WebDavClient::new(&config(server.url())).unwrap();
    let err = client.mkdir("sub").await.unwrap_err().to_string();
    assert!(err.contains("already exists"), "unexpected error: {err}");
    assert!(err.contains("405"), "unexpected error: {err}");
}

#[tokio::test]
async fn write_conflict_maps_to_parent_hint() {
    let server = MockServer::start(|_| Response::new(409));
    let client = WebDavClient::new(&config(server.url())).unwrap();
    let err = client
        .write("missing/a.txt", b"x".to_vec(), None, None)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("parent folder"), "unexpected error: {err}");
    assert!(err.contains("409"), "unexpected error: {err}");
}

#[tokio::test]
async fn delete_207_reports_inner_failure() {
    let xml = r#"<?xml version="1.0"?>
<d:multistatus xmlns:d="DAV:">
  <d:response>
    <d:href>/remote.php/dav/files/alice/a.txt</d:href>
    <d:status>HTTP/1.1 423 Locked</d:status>
  </d:response>
</d:multistatus>"#;
    let server = MockServer::start(move |_| Response::new(207).body(xml));
    let client = WebDavClient::new(&config(server.url())).unwrap();
    let err = client.delete("a.txt").await.unwrap_err().to_string();
    assert!(err.contains("delete failed"), "unexpected error: {err}");
    assert!(err.contains("423"), "unexpected error: {err}");
}

#[tokio::test]
async fn delete_success_204_is_ok() {
    let server = MockServer::start(|_| Response::new(204));
    let client = WebDavClient::new(&config(server.url())).unwrap();
    client.delete("a.txt").await.unwrap();
}

#[tokio::test]
async fn redirect_is_not_followed() {
    let server =
        MockServer::start(|_| Response::new(302).header("Location", "http://127.0.0.1:9/evil"));
    let client = WebDavClient::new(&config(server.url())).unwrap();
    let err = client.read("a.txt").await.unwrap_err().to_string();
    assert!(err.contains("302"), "unexpected error: {err}");
}

#[tokio::test]
async fn read_rejects_oversized_content_length() {
    let server = MockServer::start(|_| {
        Response::new(200)
            .header("Content-Length", &(READ_MAX_BYTES + 1).to_string())
            .no_auto_length()
    });
    let client = WebDavClient::new(&config(server.url())).unwrap();
    let err = client.read("big.bin").await.unwrap_err().to_string();
    assert!(err.contains("256 KiB"), "unexpected error: {err}");
}

#[tokio::test]
async fn read_range_sends_range_header_and_returns_partial() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let captured = seen.clone();
    let server = MockServer::start(move |req| {
        captured.lock().unwrap().push(req);
        Response::new(206)
            .header("Content-Type", "text/plain")
            .header("ETag", "\"e\"")
            .body("data")
    });
    let client = WebDavClient::new(&config(server.url())).unwrap();
    let read = client.read_range("a.txt", 10, 4).await.unwrap();
    assert_eq!(read.bytes, b"data");
    assert_eq!(read.content_type.as_deref(), Some("text/plain"));
    assert_eq!(read.etag.as_deref(), Some("\"e\""));
    let requests = seen.lock().unwrap();
    assert_eq!(
        requests[0].headers.get("range").map(String::as_str),
        Some("bytes=10-13")
    );
}

#[tokio::test]
async fn read_range_reports_total_and_truncation_from_content_range() {
    let server = MockServer::start(|_| {
        Response::new(206)
            .header("Content-Range", "bytes 10-13/20")
            .header("Content-Type", "text/plain")
            .body("data")
    });
    let client = WebDavClient::new(&config(server.url())).unwrap();
    let read = client.read_range("a.txt", 10, 4).await.unwrap();
    assert_eq!(read.bytes, b"data");
    assert_eq!(read.total_size, Some(20));
    assert!(read.truncated);
    assert_eq!(read.next_offset, Some(14));
}

#[tokio::test]
async fn read_range_reports_complete_chunk_when_range_ends_at_total() {
    let server = MockServer::start(|_| {
        Response::new(206)
            .header("Content-Range", "bytes 0-3/4")
            .body("data")
    });
    let client = WebDavClient::new(&config(server.url())).unwrap();
    let read = client.read_range("a.txt", 0, 4).await.unwrap();
    assert_eq!(read.bytes, b"data");
    assert_eq!(read.total_size, Some(4));
    assert!(!read.truncated);
    assert_eq!(read.next_offset, None);
}

#[tokio::test]
async fn read_range_416_returns_empty_chunk_past_eof() {
    let server = MockServer::start(|_| Response::new(416).header("Content-Range", "bytes */5"));
    let client = WebDavClient::new(&config(server.url())).unwrap();
    let read = client.read_range("a.txt", 10, 4).await.unwrap();
    assert!(read.bytes.is_empty());
    assert_eq!(read.total_size, Some(5));
    assert!(!read.truncated);
    assert_eq!(read.next_offset, None);
}

#[tokio::test]
async fn read_range_416_returns_empty_chunk_for_empty_file() {
    let server = MockServer::start(|_| Response::new(416).header("Content-Range", "bytes */0"));
    let client = WebDavClient::new(&config(server.url())).unwrap();
    let read = client.read_range("empty.txt", 0, 4).await.unwrap();
    assert!(read.bytes.is_empty());
    assert_eq!(read.total_size, Some(0));
    assert!(!read.truncated);
    assert_eq!(read.next_offset, None);
}

#[tokio::test]
async fn read_range_trims_incomplete_utf8_suffix_and_returns_next_offset() {
    let server = MockServer::start(|_| {
        Response::new(206)
            .header("Content-Range", "bytes 0-1/3")
            .header("Content-Type", "text/plain")
            .body(vec![0x61, 0xC3])
    });
    let client = WebDavClient::new(&config(server.url())).unwrap();
    let read = client.read_range("a.txt", 0, 2).await.unwrap();
    assert_eq!(read.bytes, b"a");
    assert_eq!(read.total_size, Some(3));
    assert!(read.truncated);
    assert_eq!(read.next_offset, Some(1));
    assert_eq!(encode_read_content(&read.bytes), ("a".to_string(), "text"));
}

#[tokio::test]
async fn read_range_does_not_trim_binary_chunk() {
    let server = MockServer::start(|_| {
        Response::new(206)
            .header("Content-Range", "bytes 0-1/4")
            .header("Content-Type", "application/octet-stream")
            .body(vec![0xff, 0xfe])
    });
    let client = WebDavClient::new(&config(server.url())).unwrap();
    let read = client.read_range("a.bin", 0, 2).await.unwrap();
    assert_eq!(read.bytes, vec![0xff, 0xfe]);
    assert!(read.truncated);
    assert_eq!(encode_read_content(&read.bytes).1, "base64");
}

#[tokio::test]
async fn read_range_sends_if_match_etag() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let captured = seen.clone();
    let server = MockServer::start(move |req| {
        captured.lock().unwrap().push(req);
        Response::new(206)
            .header("Content-Range", "bytes 0-3/4")
            .body("data")
    });
    let client = WebDavClient::new(&config(server.url())).unwrap();
    client
        .read_range_with_etag("a.txt", 0, 4, Some("\"abc\""))
        .await
        .unwrap();
    let requests = seen.lock().unwrap();
    assert_eq!(
        requests[0].headers.get("if-match").map(String::as_str),
        Some("\"abc\"")
    );
}

#[tokio::test]
async fn read_range_errors_when_server_ignores_range() {
    let server = MockServer::start(|_| Response::new(200).body("full file"));
    let client = WebDavClient::new(&config(server.url())).unwrap();
    let err = client
        .read_range("a.txt", 3, 4)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("Range"), "unexpected error: {err}");
}

#[tokio::test]
async fn read_rejects_oversized_stream_without_content_length() {
    let server = MockServer::start(|_| {
        Response::new(200)
            .no_auto_length()
            .body(vec![b'a'; READ_MAX_BYTES + 1])
    });
    let client = WebDavClient::new(&config(server.url())).unwrap();
    let err = client.read("big.bin").await.unwrap_err().to_string();
    assert!(err.contains("256 KiB"), "unexpected error: {err}");
}

#[tokio::test]
async fn list_rejects_oversized_propfind_body() {
    let server = MockServer::start(|_| {
        Response::new(207)
            .no_auto_length()
            .body(vec![b' '; PROPFIND_MAX_BYTES + 1])
    });
    let client = WebDavClient::new(&config(server.url())).unwrap();
    let err = client.list("").await.unwrap_err().to_string();
    assert!(err.contains("listing exceeds"), "unexpected error: {err}");
    assert!(err.contains("8 MiB"), "unexpected error: {err}");
}

#[tokio::test]
async fn binary_read_returns_raw_bytes() {
    let server = MockServer::start(|_| {
        Response::new(200)
            .header("Content-Type", "application/octet-stream")
            .header("ETag", "\"bin\"")
            .body(vec![0xff, 0xfe, 0x00])
    });
    let client = WebDavClient::new(&config(server.url())).unwrap();
    let read = client.read("data.bin").await.unwrap();
    assert_eq!(read.bytes, vec![0xff, 0xfe, 0x00]);
    assert_eq!(
        read.content_type.as_deref(),
        Some("application/octet-stream")
    );
    assert_eq!(read.etag.as_deref(), Some("\"bin\""));
    assert_eq!(
        encode_read_content(&read.bytes),
        ("//4A".to_string(), "base64")
    );
}

#[tokio::test]
async fn list_with_root_returns_root_relative_entries() {
    let xml = r#"<?xml version="1.0"?>
<d:multistatus xmlns:d="DAV:">
  <d:response><d:href>/remote.php/dav/files/alice/AI/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat></d:response>
  <d:response><d:href>/remote.php/dav/files/alice/AI/My%20Doc.md</d:href><d:propstat><d:prop><d:getcontentlength>12</d:getcontentlength><d:getetag>&quot;abc&quot;</d:getetag></d:prop></d:propstat></d:response>
  <d:response><d:href>/remote.php/dav/files/alice/AI/sub/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat></d:response>
</d:multistatus>"#;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let captured = seen.clone();
    let server = MockServer::start(move |req| {
        captured.lock().unwrap().push(req);
        Response::new(207).body(xml)
    });
    let mut cfg = config(server.url());
    cfg.root = "AI".to_string();
    let client = WebDavClient::new(&cfg).unwrap();
    let entries = client.list("").await.unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].path, "My Doc.md");
    assert_eq!(entries[0].etag.as_deref(), Some("\"abc\""));
    assert_eq!(entries[1].path, "sub");
    let requests = seen.lock().unwrap();
    assert_eq!(requests[0].method, "PROPFIND");
    assert_eq!(requests[0].path, "/remote.php/dav/files/alice/AI/");
    assert_eq!(
        requests[0].headers.get("depth").map(String::as_str),
        Some("1")
    );
}

#[tokio::test]
async fn request_timeout_is_reported() {
    let server = MockServer::start(|_| {
        std::thread::sleep(Duration::from_millis(400));
        Response::new(200).body("late")
    });
    let client = WebDavClient::with_timeouts(
        &config(server.url()),
        Duration::from_secs(1),
        Duration::from_millis(100),
    )
    .unwrap();
    let err = client.read("slow.txt").await.unwrap_err().to_string();
    assert!(err.contains("timed out"), "unexpected error: {err}");
    assert!(!err.contains(PASSWORD));
}

#[tokio::test]
async fn connection_failure_is_sanitized() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let client = WebDavClient::new(&config(format!("http://{addr}"))).unwrap();
    let err = client.read("a.txt").await.unwrap_err().to_string();
    assert!(err.contains("could not connect"), "unexpected error: {err}");
    assert!(!err.contains(PASSWORD));
    assert!(!err.contains("127.0.0.1"));
}
