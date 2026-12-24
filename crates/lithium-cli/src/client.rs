//! Minimal HTTP client for the local daemon API.
//!
//! The CLI talks to lithiumd over loopback with a bearer token stored in the
//! runtime directory. Keeping this client small avoids extra dependencies.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use lithium_core::config::DaemonConfig;
use lithium_core::{LithiumError, Result};
use serde_json::Value;

pub struct Client {
    addr: SocketAddr,
    host: String,
    token: String,
    timeout: Duration,
}

#[derive(Debug)]
pub struct ApiResponse {
    #[allow(dead_code)]
    pub status: u16,
    pub body: Value,
}

impl Client {
    /// Build a client for the daemon described by `config`.
    pub fn from_config(config: &DaemonConfig) -> Result<Self> {
        let mut addr = config.socket_addr()?;
        if addr.ip().is_unspecified() {
            addr = SocketAddr::new(
                if addr.is_ipv4() {
                    std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
                } else {
                    std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)
                },
                addr.port(),
            );
        }
        let token_path = config.paths().run_dir.join("cli.token");
        let token = std::fs::read_to_string(&token_path)
            .map_err(|e| {
                LithiumError::Config(format!(
                    "cannot read the CLI token at {} (run the CLI as root or as the lithium user): {e}",
                    token_path.display()
                ))
            })?
            .trim()
            .to_string();
        if token.is_empty() {
            return Err(LithiumError::Config(format!(
                "CLI token file {} is empty",
                token_path.display()
            )));
        }
        let host = if addr.is_ipv4() {
            format!("{}", addr.ip())
        } else {
            format!("[{}]", addr.ip())
        };
        Ok(Self {
            addr,
            host,
            token,
            timeout: Duration::from_secs(30),
        })
    }

    pub fn get(&self, path: &str) -> Result<ApiResponse> {
        self.request("GET", path, None)
    }

    pub fn post(&self, path: &str, body: Option<&Value>) -> Result<ApiResponse> {
        self.request("POST", path, body)
    }

    pub fn delete(&self, path: &str) -> Result<ApiResponse> {
        self.request("DELETE", path, None)
    }

    pub fn request(&self, method: &str, path: &str, body: Option<&Value>) -> Result<ApiResponse> {
        let payload = match body {
            Some(value) => serde_json::to_vec(value)?,
            None => Vec::new(),
        };
        let mut stream =
            TcpStream::connect_timeout(&self.addr, Duration::from_secs(5)).map_err(|e| {
                LithiumError::Config(format!(
                    "cannot reach the daemon at {}: {e} (is lithiumd running?)",
                    self.addr
                ))
            })?;
        stream.set_read_timeout(Some(self.timeout)).ok();
        stream.set_write_timeout(Some(self.timeout)).ok();
        let mut request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}:{}\r\nAuthorization: Bearer {}\r\nAccept: application/json\r\nConnection: close\r\n",
            self.host,
            self.addr.port(),
            self.token
        );
        if body.is_some() {
            request.push_str("Content-Type: application/json\r\n");
        }
        request.push_str(&format!("Content-Length: {}\r\n\r\n", payload.len()));
        stream
            .write_all(request.as_bytes())
            .and_then(|_| stream.write_all(&payload))
            .map_err(|e| LithiumError::Config(format!("cannot send request: {e}")))?;
        let mut raw = Vec::new();
        stream
            .read_to_end(&mut raw)
            .map_err(|e| LithiumError::Config(format!("cannot read response: {e}")))?;
        parse_response(&raw, method, path)
    }
}

fn parse_response(raw: &[u8], method: &str, path: &str) -> Result<ApiResponse> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| LithiumError::Config("malformed HTTP response from the daemon".into()))?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let mut lines = head.lines();
    let status_line = lines.next().unwrap_or_default();
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| LithiumError::Config("malformed HTTP status line from the daemon".into()))?;
    let mut chunked = false;
    for line in lines {
        if let Some((key, value)) = line.split_once(':') {
            if key.eq_ignore_ascii_case("transfer-encoding")
                && value.to_ascii_lowercase().contains("chunked")
            {
                chunked = true;
            }
        }
    }
    let body_bytes = if chunked {
        decode_chunked(&raw[split + 4..])?
    } else {
        raw[split + 4..].to_vec()
    };
    let body: Value = if body_bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body_bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&body_bytes).to_string()))
    };
    if status >= 400 {
        let message = body
            .pointer("/error/message")
            .and_then(Value::as_str)
            .or_else(|| body.get("error").and_then(Value::as_str))
            .map(str::to_string)
            .unwrap_or_else(|| format!("request failed with HTTP {status}"));
        return Err(api_error(status, message));
    }
    let _ = (method, path);
    Ok(ApiResponse { status, body })
}

fn api_error(status: u16, message: String) -> LithiumError {
    match status {
        401 => LithiumError::Unauthorized,
        403 => LithiumError::Forbidden(message),
        404 => LithiumError::NotFound(message),
        409 => LithiumError::Conflict(message),
        422 | 400 => LithiumError::Invalid(message),
        _ => LithiumError::Internal(format!("HTTP {status}: {message}")),
    }
}

fn decode_chunked(data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut rest = data;
    while let Some(pos) = rest.windows(2).position(|w| w == b"\r\n") {
        let size_line = String::from_utf8_lossy(&rest[..pos]);
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(size_hex, 16) else {
            return Err(LithiumError::Config(
                "malformed chunked response from the daemon".into(),
            ));
        };
        rest = &rest[pos + 2..];
        if size == 0 {
            break;
        }
        if rest.len() < size {
            return Err(LithiumError::Config(
                "truncated chunked response from the daemon".into(),
            ));
        }
        out.extend_from_slice(&rest[..size]);
        rest = &rest[size..];
        if rest.starts_with(b"\r\n") {
            rest = &rest[2..];
        }
    }
    Ok(out)
}

/// Validate a path-style identifier before using it in a URL path.
pub fn check_path_id(kind: &str, value: &str) -> Result<()> {
    if value.is_empty() || value.len() > 128 {
        return Err(LithiumError::Invalid(format!("{kind} is not valid")));
    }
    if !value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    {
        return Err(LithiumError::Invalid(format!(
            "{kind} contains unsupported characters"
        )));
    }
    Ok(())
}

/// Ensure an env key path segment is safe.
pub fn check_env_key(key: &str) -> Result<()> {
    if key.is_empty() || key.len() > 256 {
        return Err(LithiumError::Invalid("environment key is not valid".into()));
    }
    if key.contains('/') || key.contains('?') || key.contains('#') || key.contains(' ') {
        return Err(LithiumError::Invalid(
            "environment key contains unsupported characters".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_json_response() {
        let raw = b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 11\r\n\r\n{\"ok\":true}";
        let response = parse_response(raw, "GET", "/x").unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body["ok"], Value::Bool(true));
    }

    #[test]
    fn decodes_chunked_bodies() {
        let raw = b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n7\r\n{\"a\":1}\r\n1\r\n \r\n0\r\n\r\n";
        let response = parse_response(raw, "GET", "/x").unwrap();
        assert_eq!(response.body["a"], 1);
    }

    #[test]
    fn reports_api_errors() {
        let raw = b"HTTP/1.1 404 Not Found\r\ncontent-type: application/json\r\n\r\n{\"error\":{\"code\":\"not_found\",\"message\":\"application not found\"}}";
        let error = parse_response(raw, "GET", "/x").unwrap_err();
        assert!(matches!(error, LithiumError::NotFound(_)));
    }

    #[test]
    fn rejects_bad_identifiers() {
        assert!(check_path_id("application id", "demo").is_ok());
        assert!(check_path_id("application id", "../etc").is_err());
        assert!(check_env_key("APP_KEY").is_ok());
        assert!(check_env_key("bad/key").is_err());
    }
}
