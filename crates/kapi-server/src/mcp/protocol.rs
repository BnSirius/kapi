//! JSON-RPC 2.0 framing, bounded stdio loop, and MCP lifecycle handlers.
use super::client::McpClient;
use super::tools::{dispatch_tool, tools_schema, ToolDispatchError};
use crate::VERSION;
use serde_json::{json, Map, Value};
use std::io::{self, BufRead, Write};

const SUPPORTED_PROTOCOL_VERSIONS: [&str; 2] = ["2025-03-26", "2024-11-05"];
const LATEST_PROTOCOL_VERSION: &str = "2025-03-26";

/// Maximum size of one JSON-RPC request line read from stdin.
const MAX_LINE_BYTES: usize = 1024 * 1024;

enum LineRead {
    Eof,
    Line(String),
    TooLong,
}

fn read_bounded_line<R: BufRead>(reader: &mut R) -> io::Result<LineRead> {
    let mut buf = Vec::new();
    let mut too_long = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if buf.is_empty() && !too_long {
                return Ok(LineRead::Eof);
            }
            break;
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            if !too_long {
                if buf.len() + pos <= MAX_LINE_BYTES {
                    buf.extend_from_slice(&available[..pos]);
                } else {
                    too_long = true;
                }
            }
            reader.consume(pos + 1);
            break;
        }
        let len = available.len();
        if !too_long {
            if buf.len() + len <= MAX_LINE_BYTES {
                buf.extend_from_slice(available);
            } else {
                too_long = true;
                buf.clear();
            }
        }
        reader.consume(len);
    }
    if too_long {
        return Ok(LineRead::TooLong);
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    String::from_utf8(buf)
        .map(LineRead::Line)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid utf-8"))
}

fn write_json_line<W: Write + ?Sized>(writer: &mut W, value: &Value) -> io::Result<()> {
    let encoded =
        serde_json::to_string(value).map_err(|_| io::Error::other("json serialization failed"))?;
    writer.write_all(encoded.as_bytes())?;
    writer.write_all(b"\n")?;
    writer.flush()
}

fn rpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}

fn tool_ok(json_body: String) -> Value {
    json!({
        "content": [
            {
                "type": "text",
                "text": json_body,
            }
        ],
        "isError": false,
    })
}

fn tool_error(message: &str) -> Value {
    json!({
        "content": [
            {
                "type": "text",
                "text": message,
            }
        ],
        "isError": true,
    })
}

fn handle_initialize(params: Option<&Value>) -> Result<Value, (i64, &'static str)> {
    let requested = match params {
        None | Some(Value::Null) => None,
        Some(Value::Object(map)) => match map.get("protocolVersion") {
            None | Some(Value::Null) => None,
            Some(Value::String(v)) => Some(v.as_str()),
            Some(_) => return Err((-32602, "protocolVersion metin olmalı.")),
        },
        Some(_) => return Err((-32602, "Geçersiz initialize parametreleri.")),
    };
    let version = requested
        .filter(|v| SUPPORTED_PROTOCOL_VERSIONS.contains(v))
        .unwrap_or(LATEST_PROTOCOL_VERSION);
    Ok(json!({
        "protocolVersion": version,
        "capabilities": {
            "tools": {}
        },
        "serverInfo": {
            "name": "kapi-mcp",
            "version": VERSION,
        }
    }))
}

fn handle_tools_call<C: McpClient>(
    params: Option<&Value>,
    client: &C,
) -> Result<Value, (i64, &'static str)> {
    let Some(Value::Object(map)) = params else {
        return Err((-32602, "tools/call parametreleri JSON nesnesi olmalı."));
    };
    let Some(name) = map.get("name").and_then(Value::as_str) else {
        return Err((
            -32602,
            "tools/call için geçerli bir araç adı (name) gerekir.",
        ));
    };
    let empty = Map::new();
    let arguments = match map.get("arguments") {
        None | Some(Value::Null) => &empty,
        Some(Value::Object(obj)) => obj,
        Some(_) => return Err((-32602, "arguments bir JSON nesnesi olmalı.")),
    };
    match dispatch_tool(name, arguments, client) {
        Ok(json_body) => Ok(tool_ok(json_body)),
        Err(ToolDispatchError::Tool(msg)) => Ok(tool_error(msg)),
        Err(ToolDispatchError::Rpc(code, msg)) => Err((code, msg)),
    }
}

fn handle_message<C: McpClient>(raw: &str, client: &C) -> Option<Value> {
    let parsed: Value = match serde_json::from_str(raw) {
        Ok(value) => value,
        Err(_) => return Some(rpc_error(Value::Null, -32700, "Geçersiz JSON.")),
    };
    let Some(obj) = parsed.as_object() else {
        return Some(rpc_error(Value::Null, -32600, "Geçersiz JSON-RPC isteği."));
    };

    let has_id = obj.contains_key("id");
    let id = match obj.get("id") {
        None => Value::Null,
        Some(v @ (Value::String(_) | Value::Number(_) | Value::Null)) => v.clone(),
        Some(_) => {
            return Some(rpc_error(
                Value::Null,
                -32600,
                "Geçersiz JSON-RPC istek kimliği.",
            ));
        }
    };

    if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return has_id
            .then(|| rpc_error(id, -32600, "jsonrpc alanı \"2.0\" olmalı."))
            .or_else(|| {
                Some(rpc_error(
                    Value::Null,
                    -32600,
                    "jsonrpc alanı \"2.0\" olmalı.",
                ))
            });
    }

    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        return Some(rpc_error(
            if has_id { id } else { Value::Null },
            -32600,
            "method alanı gerekli.",
        ));
    };

    // Notifications (no `id` field) never receive a JSON-RPC response.
    if !has_id {
        return None;
    }

    let params = obj.get("params");
    let outcome = match method {
        "initialize" => handle_initialize(params),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(tools_schema()),
        "tools/call" => handle_tools_call(params, client),
        _ => Err((-32601, "Bilinmeyen yöntem.")),
    };
    Some(match outcome {
        Ok(result) => rpc_result(id, result),
        Err((code, message)) => rpc_error(id, code, message),
    })
}

/// Runs the line-delimited JSON-RPC 2.0 MCP loop until `reader` hits EOF.
pub fn serve_stdio<R: BufRead, W: Write + ?Sized, C: McpClient>(
    mut reader: R,
    writer: &mut W,
    client: &C,
) -> io::Result<()> {
    loop {
        let line = match read_bounded_line(&mut reader)? {
            LineRead::Eof => return Ok(()),
            LineRead::TooLong => {
                write_json_line(
                    writer,
                    &rpc_error(Value::Null, -32700, "İstek satırı boyut sınırını aştı."),
                )?;
                continue;
            }
            LineRead::Line(line) => line,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(reply) = handle_message(trimmed, client) {
            write_json_line(writer, &reply)?;
        }
    }
}
