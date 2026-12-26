//! Versioned request/response framing for the privileged helper.

use std::io::{Read, Write};

use serde::{Deserialize, Serialize};

use crate::{PrivError, PrivResult, UnitAction, UnitStatus};

/// Maximum frame size accepted on the socket.
pub const MAX_FRAME_BYTES: usize = 2 * 1024 * 1024;
/// Maximum unit file size.
pub const MAX_UNIT_BYTES: usize = 64 * 1024;
/// Maximum environment file size.
pub const MAX_ENV_BYTES: usize = 1024 * 1024;
/// Maximum generated configuration size.
pub const MAX_CONFIG_BYTES: usize = 1024 * 1024;

/// A request from the control plane.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub version: u32,
    pub id: String,
    pub operation: Operation,
}

/// Explicitly defined privileged operations. New operations require a protocol
/// version bump and a review of the helper's validation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Operation {
    Ping,
    PrepareApp { app_id: String },
    RemoveAppUser { app_id: String },
    InstallUnit { app_id: String, content: String },
    RemoveUnit { app_id: String },
    DaemonReload,
    UnitAction { app_id: String, action: UnitAction },
    UnitStatus { app_id: String },
    WriteAppEnv { app_id: String, content: String },
    RemoveAppEnv { app_id: String },
    WriteCaddyConfig { content: String },
}

/// Successful result payloads.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OperationResult {
    Empty,
    // Internally tagged enums cannot serialize a newtype variant that contains a
    // string; use a struct variant so a successful Ping response is representable.
    Message { message: String },
    UnitStatus(UnitStatus),
}

/// Response to one request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub version: u32,
    pub id: String,
    pub ok: bool,
    #[serde(default)]
    pub result: Option<OperationResult>,
    #[serde(default)]
    pub error: Option<ErrorPayload>,
}

/// Structured error payload.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorPayload {
    pub code: String,
    pub message: String,
}

impl Response {
    pub fn into_result(self) -> PrivResult<OperationResult> {
        if self.ok {
            self.result
                .ok_or_else(|| PrivError::Protocol("empty success response".into()))
        } else {
            let err = self.error.unwrap_or(ErrorPayload {
                code: "unknown".into(),
                message: "unknown helper error".into(),
            });
            Err(match err.code.as_str() {
                "unauthorized" => PrivError::Unauthorized(err.message),
                "invalid" => PrivError::Invalid(err.message),
                "not_found" => PrivError::NotFound(err.message),
                "unsupported" => PrivError::Unsupported(err.message),
                "command" => PrivError::Command {
                    program: "system helper".into(),
                    status: -1,
                    stderr: err.message,
                },
                _ => PrivError::Io(err.message),
            })
        }
    }
}

impl Response {
    /// Build a response for a successful operation.
    pub fn ok(id: &str, result: OperationResult) -> Self {
        Self {
            version: crate::PROTOCOL_VERSION,
            id: id.to_string(),
            ok: true,
            result: Some(result),
            error: None,
        }
    }

    /// Build a response for a failed operation.
    pub fn error(id: &str, error: &PrivError) -> Self {
        let code = match error {
            PrivError::Unauthorized(_) => "unauthorized",
            PrivError::Invalid(_) => "invalid",
            PrivError::NotFound(_) => "not_found",
            PrivError::Unsupported(_) => "unsupported",
            PrivError::Command { .. } => "command",
            PrivError::Io(_) | PrivError::Protocol(_) => "io",
        };
        Self {
            version: crate::PROTOCOL_VERSION,
            id: id.to_string(),
            ok: false,
            result: None,
            error: Some(ErrorPayload {
                code: code.to_string(),
                message: error.to_string(),
            }),
        }
    }
}

/// Read one length-prefixed frame.
pub fn read_frame(reader: &mut impl Read) -> PrivResult<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    reader
        .read_exact(&mut len_buf)
        .map_err(|e| PrivError::Io(format!("cannot read frame header: {e}")))?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(PrivError::Protocol(format!(
            "frame size {len} is outside the allowed range"
        )));
    }
    let mut buf = vec![0u8; len];
    reader
        .read_exact(&mut buf)
        .map_err(|e| PrivError::Io(format!("cannot read frame body: {e}")))?;
    Ok(buf)
}

/// Write one length-prefixed frame.
pub fn write_frame(writer: &mut impl Write, payload: &[u8]) -> PrivResult<()> {
    if payload.is_empty() || payload.len() > MAX_FRAME_BYTES {
        return Err(PrivError::Protocol("frame size out of range".into()));
    }
    let len = (payload.len() as u32).to_be_bytes();
    writer
        .write_all(&len)
        .and_then(|_| writer.write_all(payload))
        .map_err(|e| PrivError::Io(format!("cannot write frame: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_roundtrip() {
        let request = Request {
            version: crate::PROTOCOL_VERSION,
            id: "1".into(),
            operation: Operation::Ping,
        };
        let bytes = serde_json::to_vec(&request).unwrap();
        let mut buf = Vec::new();
        write_frame(&mut buf, &bytes).unwrap();
        let mut cursor = std::io::Cursor::new(buf);
        let decoded = read_frame(&mut cursor).unwrap();
        let parsed: Request = serde_json::from_slice(&decoded).unwrap();
        assert_eq!(parsed.version, crate::PROTOCOL_VERSION);
    }

    #[test]
    fn oversized_frames_are_rejected() {
        let mut cursor = std::io::Cursor::new(vec![0xff, 0xff, 0xff, 0xff]);
        assert!(matches!(
            read_frame(&mut cursor),
            Err(PrivError::Protocol(_))
        ));
    }

    #[test]
    fn error_responses_convert() {
        let resp = Response::error("x", &PrivError::Unauthorized("bad uid".into()));
        assert!(matches!(
            resp.into_result(),
            Err(PrivError::Unauthorized(_))
        ));
    }

    #[test]
    fn message_success_response_roundtrips_as_json() {
        let resp = Response::ok(
            "req-1",
            OperationResult::Message {
                message: "lithium-privd test".into(),
            },
        );
        let bytes = serde_json::to_vec(&resp).expect("success response must serialize");
        let decoded: Response = serde_json::from_slice(&bytes).expect("response must parse");
        assert!(decoded.ok);
        match decoded.result {
            Some(OperationResult::Message { message }) => {
                assert_eq!(message, "lithium-privd test");
            }
            other => panic!("unexpected result: {other:?}"),
        }
    }

    #[test]
    fn empty_success_response_roundtrips_as_json() {
        let resp = Response::ok("req-2", OperationResult::Empty);
        let bytes = serde_json::to_vec(&resp).expect("success response must serialize");
        let decoded: Response = serde_json::from_slice(&bytes).expect("response must parse");
        assert!(matches!(decoded.result, Some(OperationResult::Empty)));
    }
}
