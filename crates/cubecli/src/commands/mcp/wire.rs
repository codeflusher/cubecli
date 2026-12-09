use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use super::Server;
use crate::exit::UserError;

const MAX_MESSAGE: u64 = 2 * 1024 * 1024;
const DEFAULT_PROTOCOL: &str = "2025-11-25";

pub(super) async fn serve(server: Server) -> Result<(), UserError> {
    let mut stdin = BufReader::new(tokio::io::stdin());
    let mut stdout = tokio::io::stdout();
    let mut initialized = false;
    let mut line = Vec::new();
    loop {
        line.clear();
        let size = (&mut stdin)
            .take(MAX_MESSAGE + 1)
            .read_until(b'\n', &mut line)
            .await
            .map_err(io_error)?;
        if size == 0 {
            return Ok(());
        }
        if size as u64 > MAX_MESSAGE {
            send(
                &mut stdout,
                &error(Value::Null, -32700, "message exceeds 2 MiB"),
            )
            .await?;
            return Ok(());
        }
        let reply = match serde_json::from_slice::<Value>(&line) {
            Ok(request) => dispatch(&server, &mut initialized, request).await,
            Err(_) => Some(error(Value::Null, -32700, "invalid JSON")),
        };
        if let Some(reply) = reply {
            send(&mut stdout, &reply).await?;
        }
    }
}

async fn send(stdout: &mut tokio::io::Stdout, value: &Value) -> Result<(), UserError> {
    let mut bytes = serde_json::to_vec(value).map_err(|e| UserError::new(e.to_string()))?;
    bytes.push(b'\n');
    stdout.write_all(&bytes).await.map_err(io_error)?;
    stdout.flush().await.map_err(io_error)
}

async fn dispatch(server: &Server, initialized: &mut bool, request: Value) -> Option<Value> {
    let id = request.get("id").cloned();
    let method = request.get("method").and_then(Value::as_str);
    if request.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
        || method.is_none()
        || id
            .as_ref()
            .is_some_and(|id| !id.is_string() && !(id.is_i64() || id.is_u64()))
    {
        return Some(error(Value::Null, -32600, "invalid request"));
    }
    // Notifications have no response. This includes initialized and cancelled.
    let id = id?;
    let params = request.get("params");
    let payload = match method.expect("validated method") {
        "initialize" if !*initialized => {
            let Some(version) = params
                .and_then(|p| p.get("protocolVersion"))
                .and_then(Value::as_str)
            else {
                return Some(error(id, -32602, "protocolVersion is required"));
            };
            let version = match version {
                "2025-11-25" | "2025-06-18" | "2025-03-26" => version,
                _ => DEFAULT_PROTOCOL,
            };
            *initialized = true;
            json!({
                "protocolVersion": version,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "cubecli", "version": env!("CARGO_PKG_VERSION")},
            })
        }
        "ping" => json!({}),
        _ if !*initialized => return Some(error(id, -32002, "initialize first")),
        "tools/list" => json!({"tools": server.tools()}),
        "tools/call" => {
            let Some(name) = params.and_then(|p| p.get("name")).and_then(Value::as_str) else {
                return Some(error(id, -32602, "tool name is required"));
            };
            let arguments = params
                .and_then(|p| p.get("arguments"))
                .cloned()
                .unwrap_or_else(|| json!({}));
            match server.call(name, arguments).await {
                Ok(data) => {
                    json!({"content": [{"type": "text", "text": data.to_string()}], "structuredContent": data})
                }
                Err(err) => {
                    json!({"content": [{"type": "text", "text": err.to_string()}], "isError": true})
                }
            }
        }
        _ => return Some(error(id, -32601, "method not found")),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": payload}))
}

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn io_error(error: std::io::Error) -> UserError {
    UserError::new(format!("MCP transport: {error}"))
}
