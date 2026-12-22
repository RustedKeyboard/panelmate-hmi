//! Zero-dependency RFC 6455 WebSocket handshake (SHA-1 + Base64) and framing.

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};

const WS_MAGIC: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// Compute `Sec-WebSocket-Accept` from `Sec-WebSocket-Key` per RFC 6455.
pub fn compute_accept_key(client_key: &str) -> String {
    let mut input = String::with_capacity(client_key.len() + WS_MAGIC.len());
    input.push_str(client_key.trim());
    input.push_str(WS_MAGIC);
    let digest = sha1(input.as_bytes());
    base64_encode(&digest)
}

/// Pure-Rust SHA-1 (RFC 3174) used solely for RFC 6455 WebSocket handshake.
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = data.to_vec();
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0x00);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[derive(Clone)]
pub struct WsWriter {
    stream: Arc<Mutex<TcpStream>>,
}

impl WsWriter {
    pub fn new(stream: TcpStream) -> Self {
        Self {
            stream: Arc::new(Mutex::new(stream)),
        }
    }

    pub fn send_text(&self, text: &str) -> bool {
        self.send_frame(0x1, text.as_bytes())
    }

    pub fn send_pong(&self, payload: &[u8]) -> bool {
        self.send_frame(0xA, payload)
    }

    pub fn send_close(&self) {
        let _ = self.send_frame(0x8, &[]);
    }

    fn send_frame(&self, opcode: u8, payload: &[u8]) -> bool {
        let mut hdr = Vec::with_capacity(10);
        hdr.push(0x80 | (opcode & 0x0F));
        let len = payload.len();
        if len < 126 {
            hdr.push(len as u8);
        } else if len <= 65535 {
            hdr.push(126);
            hdr.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            hdr.push(127);
            hdr.extend_from_slice(&(len as u64).to_be_bytes());
        }
        let mut guard = match self.stream.lock() {
            Ok(g) => g,
            Err(_) => return false,
        };
        if guard.write_all(&hdr).is_err() {
            return false;
        }
        if !payload.is_empty() && guard.write_all(payload).is_err() {
            return false;
        }
        guard.flush().is_ok()
    }
}

pub enum WsMessage {
    Text(String),
    Ping(Vec<u8>),
    Close,
}

/// Read the next complete WebSocket message (handling client masking & continuation frames).
pub fn read_ws_message(stream: &mut TcpStream) -> io::Result<WsMessage> {
    let mut assembled = Vec::new();
    let mut is_text = false;

    loop {
        let mut hdr = [0u8; 2];
        stream.read_exact(&mut hdr)?;
        let fin = (hdr[0] & 0x80) != 0;
        let opcode = hdr[0] & 0x0F;
        let masked = (hdr[1] & 0x80) != 0;
        let mut len = (hdr[1] & 0x7F) as u64;

        if len == 126 {
            let mut ext = [0u8; 2];
            stream.read_exact(&mut ext)?;
            len = u16::from_be_bytes(ext) as u64;
        } else if len == 127 {
            let mut ext = [0u8; 8];
            stream.read_exact(&mut ext)?;
            len = u64::from_be_bytes(ext);
        }

        if len > 8 * 1024 * 1024 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "WS frame too large"));
        }

        let mut mask_key = [0u8; 4];
        if masked {
            stream.read_exact(&mut mask_key)?;
        }

        let mut payload = vec![0u8; len as usize];
        if len > 0 {
            stream.read_exact(&mut payload)?;
        }
        if masked {
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= mask_key[i % 4];
            }
        }

        match opcode {
            0x8 => return Ok(WsMessage::Close),
            0x9 => return Ok(WsMessage::Ping(payload)),
            0xA => continue, // Pong
            0x1 => {
                is_text = true;
                assembled.extend_from_slice(&payload);
                if fin {
                    let s = String::from_utf8_lossy(&assembled).to_string();
                    return Ok(WsMessage::Text(s));
                }
            }
            0x0 => {
                assembled.extend_from_slice(&payload);
                if fin && is_text {
                    let s = String::from_utf8_lossy(&assembled).to_string();
                    return Ok(WsMessage::Text(s));
                }
            }
            _ => continue,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc6455_accept_key_matches_spec_vector() {
        // Official RFC 6455 Section 4.2.2 test vector
        assert_eq!(
            compute_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }
}
