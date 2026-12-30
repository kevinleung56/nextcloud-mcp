use crate::path::{encode_path, normalize_root};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub host: String,
    pub user: String,
    pub password: String,
    pub root: String,
}

impl Config {
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let required = |key: &str| -> Result<String, String> {
            get(key)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .ok_or_else(|| format!("{key} is required"))
        };

        let raw_host = required("NEXTCLOUD_HOST")?;
        let host = normalize_host(&raw_host).map_err(|e| format!("NEXTCLOUD_HOST: {e}"))?;

        let user = required("NEXTCLOUD_USER")?;
        if user.contains('/') || user.contains('\0') {
            return Err("NEXTCLOUD_USER must not contain '/' or NUL".into());
        }

        let password = required("NEXTCLOUD_PASSWORD")?;

        let root = match get("NEXTCLOUD_ROOT") {
            Some(raw) if !raw.trim().is_empty() => {
                normalize_root(raw.trim()).map_err(|e| format!("NEXTCLOUD_ROOT: {e}"))?
            }
            _ => String::new(),
        };

        Ok(Config {
            host,
            user,
            password,
            root,
        })
    }

    pub fn from_env() -> Result<Self, String> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    pub fn dav_base(&self) -> String {
        format!(
            "{}/remote.php/dav/files/{}/",
            self.host,
            encode_path(&self.user)
        )
    }
}

fn normalize_host(raw: &str) -> Result<String, String> {
    if raw.chars().any(char::is_whitespace) {
        return Err("must not contain whitespace".into());
    }
    let host = raw.trim_end_matches('/');
    let (scheme, rest) = if let Some(rest) = host.strip_prefix("https://") {
        ("https", rest)
    } else if let Some(rest) = host.strip_prefix("http://") {
        ("http", rest)
    } else {
        return Err("must start with https:// (http:// only for loopback)".into());
    };
    if rest.is_empty() {
        return Err("missing host".into());
    }
    if rest.contains(['/', '@', '?', '#']) {
        return Err("must be a bare host URL without path, userinfo, query, or fragment".into());
    }
    if scheme == "http" && !is_loopback(rest) {
        return Err("http:// is only allowed for localhost, 127.0.0.1, or [::1]".into());
    }
    Ok(host.to_string())
}

fn is_loopback(rest: &str) -> bool {
    let authority = rest.split('/').next().unwrap_or(rest);
    let host = if let Some(stripped) = authority.strip_prefix('[') {
        stripped
            .split(']')
            .next()
            .map(|h| format!("[{h}]"))
            .unwrap_or_default()
    } else {
        authority.split(':').next().unwrap_or(authority).to_string()
    };
    matches!(
        host.to_ascii_lowercase().as_str(),
        "localhost" | "127.0.0.1" | "[::1]"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn cfg(pairs: &[(&str, &str)]) -> Result<Config, String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Config::from_lookup(|k| map.get(k).cloned())
    }

    fn valid() -> Vec<(&'static str, &'static str)> {
        vec![
            ("NEXTCLOUD_HOST", "https://cloud.example.com/"),
            ("NEXTCLOUD_USER", "ke vin"),
            ("NEXTCLOUD_PASSWORD", "secret"),
        ]
    }

    #[test]
    fn requires_host_user_and_password() {
        for missing in ["NEXTCLOUD_HOST", "NEXTCLOUD_USER", "NEXTCLOUD_PASSWORD"] {
            let pairs: Vec<_> = valid().into_iter().filter(|(k, _)| *k != missing).collect();
            let err = cfg(&pairs).unwrap_err();
            assert!(err.contains(missing), "error {err:?} should name {missing}");
        }
    }

    #[test]
    fn normalizes_host_and_root() {
        let mut pairs = valid();
        pairs.push(("NEXTCLOUD_ROOT", "AI/app/"));
        let c = cfg(&pairs).unwrap();
        assert_eq!(c.host, "https://cloud.example.com");
        assert_eq!(c.root, "AI/app");
        assert_eq!(
            c.dav_base(),
            "https://cloud.example.com/remote.php/dav/files/ke%20vin/"
        );
    }

    #[test]
    fn allows_http_for_loopback_only() {
        let mut loopback = valid();
        loopback[0] = ("NEXTCLOUD_HOST", "http://127.0.0.1:8080");
        assert!(cfg(&loopback).is_ok());
        for bad in ["http://cloud.example.com", "ftp://x", "https://bad host"] {
            let mut pairs = valid();
            pairs[0] = ("NEXTCLOUD_HOST", bad);
            assert!(cfg(&pairs).is_err(), "expected reject for {bad}");
        }
    }

    #[test]
    fn rejects_host_with_path_userinfo_query_or_fragment() {
        for bad in [
            "https://example.com/nextcloud",
            "http://localhost:80@evil.com",
            "https://user@example.com",
            "https://example.com?x=1",
            "https://example.com#frag",
        ] {
            let mut pairs = valid();
            pairs[0] = ("NEXTCLOUD_HOST", bad);
            assert!(cfg(&pairs).is_err(), "expected reject for {bad}");
        }
    }

    #[test]
    fn rejects_slash_in_user() {
        let mut pairs = valid();
        pairs[1] = ("NEXTCLOUD_USER", "a/b");
        assert!(cfg(&pairs).is_err());
    }
}
