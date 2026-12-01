//! Pure Rust RFC 6455 WebSocket implementation (SHA-1 + Base64 + Frame codec)
//! Zero external crates, minimal allocations, thread-safe writer.

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const MAX_PAYLOAD: usize = 2 * 1024 * 1024; // 2 MB max signaling frame

pub fn compute_websocket_accept(key: &str) -> String {
    let mut input = String::with_capacity(key.len() + WS_GUID.len());
    input.push_str(key.trim());
    input.push_str(WS_GUID);
    let digest = sha1(input.as_bytes());
    base64_encode(&digest)
}

fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x67452301;
    let mut h1: u32 = 0xEFCDAB89;
    let mut h2: u32 = 0x98BADCFE;
    let mut h3: u32 = 0x10325476;
    let mut h4: u32 = 0xC3D2E1F0;

    let bit_len = (data.len() as u64) * 8;
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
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

        let mut a = h0;
        let mut b = h1;
        let mut c = h2;
        let mut d = h3;
        let mut e = h4;

        for i in 0..80 {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(w[i]);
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

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(((bytes.len() + 2) / 3) * 4);
    let mut i = 0;
    while i + 3 <= bytes.len() {
        let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8) | (bytes[i + 2] as u32);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
        out.push(TABLE[(n & 63) as usize] as char);
        i += 3;
    }
    let rem = bytes.len() - i;
    if rem == 1 {
        let n = (bytes[i] as u32) << 16;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push('=');
        out.push('=');
    } else if rem == 2 {
        let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
        out.push('=');
    }
    out
}

#[derive(Clone)]
pub struct WsSender {
    writer: Arc<Mutex<TcpStream>>,
}

impl WsSender {
    pub fn new(stream: TcpStream) -> Self {
        Self {
            writer: Arc::new(Mutex::new(stream)),
        }
    }

    pub fn send_text(&self, text: &str) -> io::Result<()> {
        self.write_frame(0x1, text.as_bytes())
    }

    #[allow(dead_code)]
    pub fn send_binary(&self, data: &[u8]) -> io::Result<()> {
        self.write_frame(0x2, data)
    }

    pub fn try_send_binary_nonblocking(&self, data: &[u8]) -> bool {
        // For real-time 48kHz audio: if socket lock is busy, skip frame instead of building latency
        if let Ok(mut guard) = self.writer.try_lock() {
            Self::write_frame_to(&mut *guard, 0x2, data).is_ok()
        } else {
            false
        }
    }

    pub fn send_pong(&self, payload: &[u8]) -> io::Result<()> {
        self.write_frame(0xA, payload)
    }

    pub fn send_ping(&self) -> io::Result<()> {
        self.write_frame(0x9, &[])
    }

    pub fn close(&self) {
        if let Ok(mut guard) = self.writer.lock() {
            let _ = Self::write_frame_to(&mut *guard, 0x8, &[0x03, 0xE8]);
            let _ = guard.shutdown(std::net::Shutdown::Both);
        }
    }

    fn write_frame(&self, opcode: u8, payload: &[u8]) -> io::Result<()> {
        let mut guard = self
            .writer
            .lock()
            .map_err(|_| io::Error::new(io::ErrorKind::Other, "lock poisoned"))?;
        Self::write_frame_to(&mut *guard, opcode, payload)
    }

    fn write_frame_to(stream: &mut TcpStream, opcode: u8, payload: &[u8]) -> io::Result<()> {
        let len = payload.len();
        let mut header = [0u8; 10];
        header[0] = 0x80 | (opcode & 0x0F);
        let header_len = if len < 126 {
            header[1] = len as u8;
            2
        } else if len < 65536 {
            header[1] = 126;
            header[2..4].copy_from_slice(&(len as u16).to_be_bytes());
            4
        } else {
            header[1] = 127;
            header[2..10].copy_from_slice(&(len as u64).to_be_bytes());
            10
        };
        stream.write_all(&header[..header_len])?;
        stream.write_all(payload)?;
        stream.flush()
    }
}

#[allow(dead_code)]
pub enum WsMessage {
    Text(String),
    Binary(Vec<u8>),
    Close,
}

pub struct WsReader {
    stream: TcpStream,
    prebuffer: Vec<u8>,
    pre_pos: usize,
    frag_opcode: u8,
    frag_buf: Vec<u8>,
}

impl WsReader {
    pub fn new(stream: TcpStream, initial_bytes: Vec<u8>) -> Self {
        Self {
            stream,
            prebuffer: initial_bytes,
            pre_pos: 0,
            frag_opcode: 0,
            frag_buf: Vec::new(),
        }
    }

    fn read_exact_bytes(&mut self, out: &mut [u8]) -> io::Result<()> {
        let mut filled = 0;
        while filled < out.len() {
            if self.pre_pos < self.prebuffer.len() {
                let avail = self.prebuffer.len() - self.pre_pos;
                let take = avail.min(out.len() - filled);
                out[filled..filled + take]
                    .copy_from_slice(&self.prebuffer[self.pre_pos..self.pre_pos + take]);
                self.pre_pos += take;
                filled += take;
                if self.pre_pos >= self.prebuffer.len() {
                    self.prebuffer.clear();
                    self.pre_pos = 0;
                }
            } else {
                let n = self.stream.read(&mut out[filled..])?;
                if n == 0 {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "eof"));
                }
                filled += n;
            }
        }
        Ok(())
    }

    pub fn next_message(&mut self, sender: &WsSender) -> io::Result<WsMessage> {
        loop {
            let mut hdr = [0u8; 2];
            self.read_exact_bytes(&mut hdr)?;

            let fin = (hdr[0] & 0x80) != 0;
            let opcode = hdr[0] & 0x0F;
            let masked = (hdr[1] & 0x80) != 0;
            let mut len = (hdr[1] & 0x7F) as usize;

            if len == 126 {
                let mut ext = [0u8; 2];
                self.read_exact_bytes(&mut ext)?;
                len = u16::from_be_bytes(ext) as usize;
            } else if len == 127 {
                let mut ext = [0u8; 8];
                self.read_exact_bytes(&mut ext)?;
                let big = u64::from_be_bytes(ext);
                if big > MAX_PAYLOAD as u64 {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too big"));
                }
                len = big as usize;
            }

            if len > MAX_PAYLOAD {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too big"));
            }

            let mut mask = [0u8; 4];
            if masked {
                self.read_exact_bytes(&mut mask)?;
            }

            let mut payload = vec![0u8; len];
            if len > 0 {
                self.read_exact_bytes(&mut payload)?;
            }

            if masked {
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= mask[i & 3];
                }
            }

            match opcode {
                0x8 => return Ok(WsMessage::Close),
                0x9 => {
                    let _ = sender.send_pong(&payload);
                }
                0xA => {
                    // Pong
                }
                0x1 | 0x2 => {
                    if fin {
                        if opcode == 0x1 {
                            let s = String::from_utf8_lossy(&payload).into_owned();
                            return Ok(WsMessage::Text(s));
                        } else {
                            return Ok(WsMessage::Binary(payload));
                        }
                    } else {
                        self.frag_opcode = opcode;
                        self.frag_buf = payload;
                    }
                }
                0x0 if self.frag_opcode != 0 => {
                    if self.frag_buf.len() + payload.len() > MAX_PAYLOAD {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "fragmented message too big",
                        ));
                    }
                    self.frag_buf.extend_from_slice(&payload);
                    if fin {
                        let op = self.frag_opcode;
                        self.frag_opcode = 0;
                        let full = std::mem::take(&mut self.frag_buf);
                        if op == 0x1 {
                            let s = String::from_utf8_lossy(&full).into_owned();
                            return Ok(WsMessage::Text(s));
                        } else {
                            return Ok(WsMessage::Binary(full));
                        }
                    }
                }
                _ => {}
            }
        }
    }
}
