use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathError {
    Empty,
    InvalidSegment,
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PathError::Empty => write!(f, "path must not be empty"),
            PathError::InvalidSegment => write!(
                f,
                "path contains an invalid segment (empty, '.', '..', or NUL)"
            ),
        }
    }
}

impl std::error::Error for PathError {}

pub fn normalize_tool_path(input: &str, allow_empty: bool) -> Result<String, PathError> {
    if input.contains('\0') {
        return Err(PathError::InvalidSegment);
    }
    let trimmed = input.trim_matches('/');
    if trimmed.is_empty() {
        return if allow_empty {
            Ok(String::new())
        } else {
            Err(PathError::Empty)
        };
    }
    for segment in trimmed.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(PathError::InvalidSegment);
        }
    }
    Ok(trimmed.to_string())
}

pub fn normalize_root(input: &str) -> Result<String, PathError> {
    normalize_tool_path(input, true)
}

pub fn encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub fn full_path(root: &str, path: &str) -> String {
    match (root.is_empty(), path.is_empty()) {
        (true, _) => path.to_string(),
        (false, true) => root.to_string(),
        (false, false) => format!("{root}/{path}"),
    }
}

pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_value(bytes[i + 1]), hex_value(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_value(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_edges_and_allows_empty_root() {
        assert_eq!(
            normalize_tool_path("/AI/notes/", false),
            Ok("AI/notes".into())
        );
        assert_eq!(normalize_tool_path("", true), Ok(String::new()));
        assert_eq!(normalize_tool_path("/", true), Ok(String::new()));
        assert!(normalize_tool_path("", false).is_err());
    }

    #[test]
    fn rejects_traversal_and_malformed_paths() {
        for bad in ["a/../b", "..", "a/./b", "a//b", "a\0b", "."] {
            assert!(
                normalize_tool_path(bad, false).is_err(),
                "expected error for {bad:?}"
            );
        }
    }

    #[test]
    fn encodes_path_segments_but_keeps_slashes() {
        assert_eq!(encode_path("My Folder/ü-1_x"), "My%20Folder/%C3%BC-1_x");
    }

    #[test]
    fn decodes_percent_encoding_and_leaves_invalid_sequences() {
        assert_eq!(percent_decode("My%20Folder/%C3%BC"), "My Folder/ü");
        assert_eq!(percent_decode("a%ZZb"), "a%ZZb");
    }

    #[test]
    fn joins_root_and_path() {
        assert_eq!(full_path("AI", "notes/a.md"), "AI/notes/a.md");
        assert_eq!(full_path("", "a"), "a");
    }
}
