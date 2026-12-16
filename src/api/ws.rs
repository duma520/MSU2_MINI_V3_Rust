//! 最小 WebSocket 实现（RFC 6455 子集）。
//!
//! 只做本项目需要的事：握手 + 收/发 text 与 binary 帧 + ping/pong + close。
//! Python 版手写同一套（`_ws_handshake` / `_ws_recv` / `_ws_send`），这里逐字段对齐。

use std::io::{Read, Write};
use std::net::TcpStream;

use base64::Engine;
use sha1::{Digest, Sha1};

/// 协议规定的 GUID（`Sec-WebSocket-Accept` 算法的一部分）。
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// 计算 `Sec-WebSocket-Accept`。
pub fn accept_key(client_key: &str) -> String {
    let mut h = Sha1::new();
    h.update(client_key.as_bytes());
    h.update(WS_GUID.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(h.finalize())
}

/// 完成握手：把 101 响应写回去。返回 true 表示成功。
pub fn handshake(stream: &mut TcpStream, headers: &[(String, String)]) -> bool {
    let key = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("sec-websocket-key"))
        .map(|(_, v)| v.clone());
    let Some(key) = key else {
        let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n");
        return false;
    };
    let resp = format!(
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {}\r\n\r\n",
        accept_key(&key)
    );
    stream.write_all(resp.as_bytes()).is_ok() && stream.flush().is_ok()
}

/// 一帧的内容。
pub enum Frame {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close,
    /// 数据不够，需要继续读（不完整帧）。
    Incomplete,
}

/// 从流里读一帧。阻塞到拿到完整帧或出错。
pub fn read_frame(stream: &mut TcpStream) -> Option<Frame> {
    let mut head = [0u8; 2];
    stream.read_exact(&mut head).ok()?;
    let opcode = head[0] & 0x0F;
    let masked = (head[1] & 0x80) != 0;
    let mut len = (head[1] & 0x7F) as u64;

    if len == 126 {
        let mut b = [0u8; 2];
        stream.read_exact(&mut b).ok()?;
        len = u16::from_be_bytes(b) as u64;
    } else if len == 127 {
        let mut b = [0u8; 8];
        stream.read_exact(&mut b).ok()?;
        len = u64::from_be_bytes(b);
    }
    // 防御：单帧上限 32MB，避免恶意长度把内存吃光。
    if len > 32 * 1024 * 1024 {
        return None;
    }

    let mut mask = [0u8; 4];
    if masked {
        stream.read_exact(&mut mask).ok()?;
    }
    let mut payload = vec![0u8; len as usize];
    if len > 0 {
        stream.read_exact(&mut payload).ok()?;
    }
    if masked {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i & 3];
        }
    }

    Some(match opcode {
        0x1 => Frame::Text(String::from_utf8_lossy(&payload).into_owned()),
        0x2 => Frame::Binary(payload),
        0x8 => Frame::Close,
        0x9 => Frame::Ping(payload),
        0xA => Frame::Pong(payload),
        _ => Frame::Incomplete,
    })
}

/// 写一帧（服务端发出的帧不加掩码）。
pub fn write_frame(stream: &mut TcpStream, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
    let mut out = Vec::with_capacity(payload.len() + 10);
    out.push(0x80 | opcode);
    let n = payload.len();
    if n < 126 {
        out.push(n as u8);
    } else if n <= 0xFFFF {
        out.push(126);
        out.extend_from_slice(&(n as u16).to_be_bytes());
    } else {
        out.push(127);
        out.extend_from_slice(&(n as u64).to_be_bytes());
    }
    out.extend_from_slice(payload);
    stream.write_all(&out)?;
    stream.flush()
}

/// 发文本帧。
pub fn send_text(stream: &mut TcpStream, s: &str) -> std::io::Result<()> {
    write_frame(stream, 0x1, s.as_bytes())
}

/// 发二进制帧。
pub fn send_binary(stream: &mut TcpStream, data: &[u8]) -> std::io::Result<()> {
    write_frame(stream, 0x2, data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accept_key_matches_rfc_example() {
        // RFC 6455 §1.3 的官方示例
        assert_eq!(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn accept_key_changes_with_input() {
        assert_ne!(accept_key("aaa"), accept_key("bbb"));
    }
}
