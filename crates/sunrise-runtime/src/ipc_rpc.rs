use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::sync::Arc;
use sunrise_abi::is_sandbox_isolated;
use uuid::Uuid;

use crate::error::RuntimeError;

pub const IPC_OP_HANDSHAKE: u32 = 0;
pub const IPC_OP_FRAME: u32 = 1;
pub const IPC_OP_CLOSE: u32 = 2;
pub const IPC_OP_PING: u32 = 3;
pub const IPC_OP_PONG: u32 = 4;
pub const MAX_IPC_FRAME_LEN: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityTimestamps {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityAssets {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub large_image: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub large_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub small_image: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub small_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityButton {
    pub label: String,
    pub url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityPayload {
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub activity_type: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamps: Option<ActivityTimestamps>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assets: Option<ActivityAssets>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub buttons: Vec<ActivityButton>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpcFrame {
    pub opcode: u32,
    pub payload_json: String,
}

pub fn encode_ipc_frame(opcode: u32, payload_json: &str) -> Result<Vec<u8>, RuntimeError> {
    let bytes = payload_json.as_bytes();
    if bytes.len() > MAX_IPC_FRAME_LEN {
        return Err(RuntimeError::Ipc(format!(
            "ipc payload exceeds max frame length ({} bytes)",
            bytes.len()
        )));
    }
    let mut frame = Vec::with_capacity(8 + bytes.len());
    frame.extend_from_slice(&opcode.to_le_bytes());
    frame.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    frame.extend_from_slice(bytes);
    Ok(frame)
}

pub fn decode_ipc_frame<R: Read>(reader: &mut R) -> Result<IpcFrame, RuntimeError> {
    let mut header = [0u8; 8];
    reader.read_exact(&mut header)?;
    let opcode = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    let length = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if length > MAX_IPC_FRAME_LEN {
        return Err(RuntimeError::Ipc(format!(
            "incoming ipc frame too large ({length} bytes)"
        )));
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body)?;
    let payload_json = String::from_utf8(body)
        .map_err(|e| RuntimeError::Ipc(format!("invalid utf8 in ipc frame: {e}")))?;
    Ok(IpcFrame {
        opcode,
        payload_json,
    })
}

pub enum RpcTransport {
    Mock { frames: Arc<Mutex<Vec<IpcFrame>>> },
    NamedPipe { pipe_prefix: String },
}

pub struct IpcRpcClient {
    transport: RpcTransport,
    client_id: Mutex<Option<String>>,
    last_activity: Mutex<Option<ActivityPayload>>,
    connected_pipe: Mutex<Option<std::fs::File>>,
    pipe_name: Mutex<Option<String>>,
}

impl IpcRpcClient {
    pub fn auto() -> Self {
        if is_sandbox_isolated() {
            Self::mock().0
        } else {
            Self::named_pipe("discord-ipc-")
        }
    }

    pub fn mock() -> (Self, Arc<Mutex<Vec<IpcFrame>>>) {
        let frames = Arc::new(Mutex::new(Vec::new()));
        let client = Self {
            transport: RpcTransport::Mock {
                frames: frames.clone(),
            },
            client_id: Mutex::new(None),
            last_activity: Mutex::new(None),
            connected_pipe: Mutex::new(None),
            pipe_name: Mutex::new(None),
        };
        (client, frames)
    }

    pub fn named_pipe(pipe_prefix: impl Into<String>) -> Self {
        Self {
            transport: RpcTransport::NamedPipe {
                pipe_prefix: pipe_prefix.into(),
            },
            client_id: Mutex::new(None),
            last_activity: Mutex::new(None),
            connected_pipe: Mutex::new(None),
            pipe_name: Mutex::new(None),
        }
    }

    pub fn is_mock(&self) -> bool {
        matches!(self.transport, RpcTransport::Mock { .. })
    }

    pub fn connected_pipe_name(&self) -> Option<String> {
        self.pipe_name.lock().clone()
    }

    pub fn last_activity(&self) -> Option<ActivityPayload> {
        self.last_activity.lock().clone()
    }

    pub fn connect(&self, client_id: &str) -> Result<(), RuntimeError> {
        *self.client_id.lock() = Some(client_id.to_owned());
        let handshake_json = serde_json::json!({
            "v": 1,
            "client_id": client_id,
        })
        .to_string();
        match &self.transport {
            RpcTransport::Mock { frames } => {
                frames.lock().push(IpcFrame {
                    opcode: IPC_OP_HANDSHAKE,
                    payload_json: handshake_json,
                });
                *self.pipe_name.lock() = Some("mock://discord-ipc-0".to_owned());
                Ok(())
            }
            RpcTransport::NamedPipe { pipe_prefix } => {
                let mut last_err = None;
                for index in 0..10 {
                    let path = format!(r"\\.\pipe\{pipe_prefix}{index}");
                    match std::fs::OpenOptions::new()
                        .read(true)
                        .write(true)
                        .open(&path)
                    {
                        Ok(mut file) => {
                            let bytes = encode_ipc_frame(IPC_OP_HANDSHAKE, &handshake_json)?;
                            file.write_all(&bytes)?;
                            file.flush()?;
                            *self.pipe_name.lock() = Some(path);
                            *self.connected_pipe.lock() = Some(file);
                            return Ok(());
                        }
                        Err(err) => {
                            last_err = Some(err);
                        }
                    }
                }
                Err(RuntimeError::Ipc(format!(
                    "failed to connect to ipc pipe '{pipe_prefix}*': {}",
                    last_err
                        .map(|e| e.to_string())
                        .unwrap_or_else(|| "none available".to_owned())
                )))
            }
        }
    }

    pub fn set_activity(&self, plugin_id: &str, activity: ActivityPayload) -> Result<(), RuntimeError> {
        let pid = std::process::id();
        let nonce = Uuid::new_v4().to_string();
        let cmd = serde_json::json!({
            "cmd": "SET_ACTIVITY",
            "args": {
                "pid": pid,
                "activity": activity,
            },
            "nonce": format!("{plugin_id}:{nonce}"),
        });
        self.send_frame(IPC_OP_FRAME, &cmd.to_string())?;
        *self.last_activity.lock() = Some(activity);
        Ok(())
    }

    pub fn clear_activity(&self, plugin_id: &str) -> Result<(), RuntimeError> {
        let pid = std::process::id();
        let nonce = Uuid::new_v4().to_string();
        let cmd = serde_json::json!({
            "cmd": "SET_ACTIVITY",
            "args": {
                "pid": pid,
                "activity": serde_json::Value::Null,
            },
            "nonce": format!("{plugin_id}:{nonce}"),
        });
        self.send_frame(IPC_OP_FRAME, &cmd.to_string())?;
        *self.last_activity.lock() = None;
        Ok(())
    }

    pub fn send_frame(&self, opcode: u32, payload_json: &str) -> Result<(), RuntimeError> {
        match &self.transport {
            RpcTransport::Mock { frames } => {
                let _ = encode_ipc_frame(opcode, payload_json)?;
                frames.lock().push(IpcFrame {
                    opcode,
                    payload_json: payload_json.to_owned(),
                });
                Ok(())
            }
            RpcTransport::NamedPipe { .. } => {
                let mut guard = self.connected_pipe.lock();
                let file = guard
                    .as_mut()
                    .ok_or_else(|| RuntimeError::Ipc("ipc pipe not connected".to_owned()))?;
                let bytes = encode_ipc_frame(opcode, payload_json)?;
                file.write_all(&bytes)?;
                file.flush()?;
                Ok(())
            }
        }
    }

    pub fn close(&self) {
        if let Some(mut file) = self.connected_pipe.lock().take() {
            if let Ok(bytes) = encode_ipc_frame(IPC_OP_CLOSE, "{}") {
                let _ = file.write_all(&bytes);
                let _ = file.flush();
            }
        }
        *self.pipe_name.lock() = None;
    }
}

impl Drop for IpcRpcClient {
    fn drop(&mut self) {
        self.close();
    }
}
