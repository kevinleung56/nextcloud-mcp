use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

struct McpProcess {
    child: Child,
    rx: mpsc::Receiver<String>,
}

impl McpProcess {
    fn spawn() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_nextcloud-mcp"))
            .env("NEXTCLOUD_HOST", "http://127.0.0.1:9")
            .env("NEXTCLOUD_USER", "test")
            .env("NEXTCLOUD_PASSWORD", "test-secret-password-9f3a")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn server");
        let stdout = child.stdout.take().expect("stdout");
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                match line {
                    Ok(line) => {
                        if tx.send(line).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        Self { child, rx }
    }

    fn send(&mut self, message: Value) {
        let stdin = self.child.stdin.as_mut().expect("stdin");
        writeln!(stdin, "{}", serde_json::to_string(&message).unwrap()).unwrap();
        stdin.flush().unwrap();
    }

    fn recv_id(&self, id: u64) -> Value {
        loop {
            let line = self
                .rx
                .recv_timeout(Duration::from_secs(10))
                .expect("timed out or server closed stdout");
            let value: Value = serde_json::from_str(&line).expect("stdout line is valid JSON");
            if value.get("id") == Some(&json!(id)) {
                return value;
            }
        }
    }
}

impl Drop for McpProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn modern_meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "0.1.0"},
        "io.modelcontextprotocol/clientCapabilities": {}
    })
}

#[test]
fn modern_discover_and_tools_list() {
    let mut p = McpProcess::spawn();
    p.send(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "server/discover",
        "params": {"_meta": modern_meta()}
    }));
    let discover = p.recv_id(1);
    let result = &discover["result"];
    assert_eq!(result["resultType"], "complete");
    assert!(
        result["supportedVersions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "2026-07-28")
    );
    assert!(result["capabilities"].get("tools").is_some());

    p.send(json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list",
        "params": {"_meta": modern_meta()}
    }));
    let listed = p.recv_id(2);
    let tools = listed["result"]["tools"].as_array().expect("tools array");
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        vec!["nc_delete", "nc_list", "nc_mkdir", "nc_read", "nc_write"]
    );
    for tool in tools {
        assert!(tool["title"].as_str().is_some_and(|s| !s.is_empty()));
        assert!(
            tool["annotations"]["title"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
        );
        assert!(tool["description"].as_str().is_some_and(|s| !s.is_empty()));
        assert!(tool.get("inputSchema").is_some());
        assert!(tool.get("outputSchema").is_some());
        assert!(tool.get("annotations").is_some());
    }
    let by_name = |name: &str| tools.iter().find(|t| t["name"] == name).unwrap();
    assert_eq!(by_name("nc_list")["annotations"]["readOnlyHint"], true);
    assert_eq!(by_name("nc_read")["annotations"]["readOnlyHint"], true);
    assert_eq!(by_name("nc_write")["annotations"]["destructiveHint"], true);
    assert_eq!(by_name("nc_write")["annotations"]["readOnlyHint"], false);

    let read_desc = by_name("nc_read")["description"].as_str().unwrap();
    assert!(
        read_desc.contains("truncated"),
        "unexpected description: {read_desc}"
    );
    assert!(
        read_desc.contains("partial"),
        "unexpected description: {read_desc}"
    );
    assert!(
        read_desc.contains("complete") && read_desc.contains("assembled"),
        "unexpected description: {read_desc}"
    );
    let read_output = &by_name("nc_read")["outputSchema"];
    for field in ["total_size", "truncated", "next_offset", "complete"] {
        assert!(
            read_output["properties"].get(field).is_some(),
            "nc_read output schema missing {field}: {read_output}"
        );
    }
    let read_input = &by_name("nc_read")["inputSchema"];
    assert!(
        read_input["properties"].get("etag").is_some(),
        "nc_read input schema missing etag: {read_input}"
    );
    let offset_desc = read_input["properties"]["offset"]["description"]
        .as_str()
        .unwrap_or("");
    assert!(
        offset_desc.contains("UTF-8"),
        "offset description should warn about UTF-8 splits: {offset_desc}"
    );
}

#[test]
fn legacy_initialize_and_tools_list() {
    let mut p = McpProcess::spawn();
    p.send(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "test", "version": "0.1.0"}
        }
    }));
    let init = p.recv_id(1);
    assert!(init.get("result").is_some());
    p.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    p.send(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
    let listed = p.recv_id(2);
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 5);
    for expected in ["nc_list", "nc_read", "nc_write", "nc_mkdir", "nc_delete"] {
        assert!(names.contains(&expected));
    }
}

#[test]
fn invalid_if_match_is_tool_execution_error() {
    let mut p = McpProcess::spawn();
    p.send(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "nc_write",
            "arguments": {"path": "a.txt", "content": "x", "if_match": ""},
            "_meta": modern_meta()
        }
    }));
    let response = p.recv_id(1);
    assert!(
        response.get("error").is_none(),
        "unexpected protocol error: {response}"
    );
    let result = &response["result"];
    assert_eq!(result["isError"], true);
    let text = result["content"][0]["text"].as_str().expect("text content");
    assert!(text.contains("if_match"), "unexpected message: {text}");
    assert!(!text.contains("test-secret-password-9f3a"));
    assert!(!text.contains("127.0.0.1"));
}

#[test]
fn invalid_path_is_tool_execution_error() {
    let mut p = McpProcess::spawn();
    p.send(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "nc_list",
            "arguments": {"path": "../etc"},
            "_meta": modern_meta()
        }
    }));
    let response = p.recv_id(1);
    assert!(
        response.get("error").is_none(),
        "unexpected protocol error: {response}"
    );
    let result = &response["result"];
    assert_eq!(result["isError"], true);
    let text = result["content"][0]["text"].as_str().expect("text content");
    assert!(text.contains("invalid path"), "unexpected message: {text}");
    assert!(!text.contains("NEXTCLOUD_PASSWORD"));
    assert!(!text.contains("test-secret-password-9f3a"));
    assert!(!text.contains("127.0.0.1"));
}
