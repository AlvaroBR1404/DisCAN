//! Unified Rust HTTP + WebRTC Signaling + WASAPI Audio Bridge Server
//! Replaces both Node.js (server.js) and C# (DisCAM.AudioAgent.exe) in ~4 MB of RAM!

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::json_util::{extract_bool, extract_raw, extract_str, extract_u32, json_escape};
use crate::processes::{find_discord_root, list_open_apps, DiscordInfo};
use crate::tunnel::TunnelManager;
use crate::wasapi::{LoopbackMode, WasapiCapture};
use crate::ws::{compute_websocket_accept, WsMessage, WsReader, WsSender};

const CREATE_NO_WINDOW: u32 = 0x08000000;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn gen_peer_id() -> String {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!("p{:x}{:04x}", n, ts & 0xFFFF)
}

#[derive(Clone)]
struct StreamMeta {
    label: String,
    resolution: String,
    fps: u32,
    discord_muted: bool,
    audio_source: String,
    has_audio: bool,
}

impl StreamMeta {
    fn to_json(&self) -> String {
        format!(
            "{{\"label\":\"{}\",\"resolution\":\"{}\",\"fps\":{},\"discordMuted\":{},\"audioSource\":\"{}\",\"hasAudio\":{}}}",
            json_escape(&self.label),
            json_escape(&self.resolution),
            self.fps,
            self.discord_muted,
            json_escape(&self.audio_source),
            self.has_audio
        )
    }
}

#[derive(Clone)]
struct Peer {
    id: String,
    name: String,
    device: String,
    is_streaming: bool,
    stream_meta: Option<StreamMeta>,
    joined_at: u64,
    ws: WsSender,
}

impl Peer {
    fn summary_json(&self) -> String {
        let meta_str = self
            .stream_meta
            .as_ref()
            .map(|m| m.to_json())
            .unwrap_or_else(|| "null".into());
        format!(
            "{{\"id\":\"{}\",\"name\":\"{}\",\"device\":\"{}\",\"isStreaming\":{},\"streamMeta\":{},\"joinedAt\":{}}}",
            json_escape(&self.id),
            json_escape(&self.name),
            json_escape(&self.device),
            self.is_streaming,
            meta_str,
            self.joined_at
        )
    }
}

// ===================== Audio Engine State =====================
pub struct AudioHub {
    clients: Mutex<HashMap<u64, WsSender>>,
    capture: Mutex<WasapiCapture>,
    state: Mutex<AudioConfigState>,
}

struct AudioConfigState {
    mode: String,
    target_pid: u32,
    capturing_requested: bool,
    last_discord: DiscordInfo,
}

impl AudioHub {
    pub fn new() -> Arc<Self> {
        let discord = find_discord_root();
        let hub = Arc::new(Self {
            clients: Mutex::new(HashMap::new()),
            capture: Mutex::new(WasapiCapture::new()),
            state: Mutex::new(AudioConfigState {
                mode: "exclude-discord".into(),
                target_pid: 0,
                capturing_requested: false,
                last_discord: discord,
            }),
        });

        // Background Discord process watcher (auto-restarts WASAPI if Discord opens/restarts!)
        let hub_clone = hub.clone();
        thread::spawn(move || loop {
            thread::sleep(Duration::from_millis(2500));
            let current = find_discord_root();
            let mut need_restart = false;
            {
                let mut st = hub_clone.state.lock().unwrap();
                if current.found != st.last_discord.found || current.root_pid != st.last_discord.root_pid {
                    st.last_discord = current;
                    if st.capturing_requested && st.mode == "exclude-discord" {
                        need_restart = true;
                    }
                }
            }
            if need_restart {
                let err = hub_clone.start_or_restart("exclude-discord", 0).err();
                hub_clone.broadcast_status(err.as_deref());
            }
        });

        hub
    }

    pub fn is_capturing(&self) -> bool {
        self.capture
            .lock()
            .map(|c| c.is_running.load(Ordering::Relaxed))
            .unwrap_or(false)
    }

    pub fn start_or_restart(self: &Arc<Self>, mode: &str, requested_pid: u32) -> Result<(), String> {
        let discord = find_discord_root();
        {
            let mut st = self.state.lock().unwrap();
            st.mode = mode.to_string();
            st.target_pid = requested_pid;
            st.capturing_requested = true;
            st.last_discord = discord.clone();
        }

        let (target_pid, lb_mode) = if mode == "include-process" {
            if requested_pid == 0 {
                self.capture.lock().unwrap().stop();
                return Err("Selecione uma janela/jogo primeiro.".into());
            }
            (requested_pid, LoopbackMode::IncludeProcessTree)
        } else if mode == "system" {
            (std::process::id(), LoopbackMode::ExcludeProcessTree)
        } else if discord.found {
            (discord.root_pid, LoopbackMode::ExcludeProcessTree)
        } else {
            (std::process::id(), LoopbackMode::ExcludeProcessTree)
        };

        let weak_hub = Arc::downgrade(self);
        let mut cap = self.capture.lock().unwrap();
        cap.start(target_pid, lb_mode, move |pcm_bytes| {
            if let Some(hub) = weak_hub.upgrade() {
                if let Ok(clients) = hub.clients.lock() {
                    for sender in clients.values() {
                        sender.try_send_binary_nonblocking(pcm_bytes);
                    }
                }
            }
        })
    }

    pub fn stop_capture(&self) {
        {
            let mut st = self.state.lock().unwrap();
            st.capturing_requested = false;
        }
        self.capture.lock().unwrap().stop();
    }

    pub fn status_json(&self, err: Option<&str>) -> String {
        let capturing = self.is_capturing();
        let st = self.state.lock().unwrap();
        format!(
            "{{\"type\":\"status\",\"capturing\":{},\"mode\":\"{}\",\"targetPid\":{},\"discordDetected\":{},\"discordProcessName\":\"{}\",\"discordPid\":{},\"error\":\"{}\"}}",
            capturing,
            json_escape(&st.mode),
            st.target_pid,
            st.last_discord.found,
            json_escape(&st.last_discord.process_name),
            st.last_discord.root_pid,
            json_escape(err.unwrap_or(""))
        )
    }

    pub fn broadcast_status(&self, err: Option<&str>) {
        let msg = self.status_json(err);
        if let Ok(clients) = self.clients.lock() {
            for s in clients.values() {
                let _ = s.send_text(&msg);
            }
        }
    }
}

// ===================== Shared App Context =====================
#[allow(dead_code)]
pub struct ServerContext {
    pub root_dir: PathBuf,
    pub public_dir: PathBuf,
    pub turn_config_path: PathBuf,
    rooms: Mutex<HashMap<String, HashMap<String, Peer>>>,
    cf_turn_cache: Mutex<Option<(String, String, Instant)>>, // (cache_key, ice_json, expires_at)
    pub audio_hub: Arc<AudioHub>,
    pub tunnel: Arc<TunnelManager>,
    pub lan_ips: Vec<String>,
}

impl ServerContext {
    pub fn new(root_dir: PathBuf, audio_hub: Arc<AudioHub>, tunnel: Arc<TunnelManager>) -> Arc<Self> {
        let public_dir = root_dir.join("public");
        let turn_config_path = root_dir.join("turn-config.json");
        let lan_ips = detect_private_lan_ips();
        Arc::new(Self {
            root_dir,
            public_dir,
            turn_config_path,
            rooms: Mutex::new(HashMap::new()),
            cf_turn_cache: Mutex::new(None),
            audio_hub,
            tunnel,
            lan_ips,
        })
    }
}

pub fn start_http_and_ws_server(ctx: Arc<ServerContext>, port: u16) -> Result<(), String> {
    let listener = TcpListener::bind(("0.0.0.0", port))
        .map_err(|e| format!("Porta {} ocupada ({})", port, e))?;

    // Heartbeat thread (pings WebSocket peers every 25s so Cloudflare Tunnel stays alive)
    let hb_ctx = ctx.clone();
    thread::spawn(move || loop {
        thread::sleep(Duration::from_secs(25));
        if let Ok(rooms) = hb_ctx.rooms.lock() {
            for room in rooms.values() {
                for peer in room.values() {
                    let _ = peer.ws.send_ping();
                }
            }
        }
    });

    thread::spawn(move || {
        for incoming in listener.incoming().flatten() {
            let c = ctx.clone();
            thread::spawn(move || {
                let _ = handle_tcp_connection(incoming, c, false);
            });
        }
    });

    Ok(())
}

/// Optional compatibility listener on 127.0.0.1:47821 so existing index.html AudioAgentClient connects directly too
pub fn start_audio_compat_server(ctx: Arc<ServerContext>, port: u16) {
    if let Ok(listener) = TcpListener::bind(("127.0.0.1", port)) {
        thread::spawn(move || {
            for incoming in listener.incoming().flatten() {
                let c = ctx.clone();
                thread::spawn(move || {
                    let _ = handle_tcp_connection(incoming, c, true);
                });
            }
        });
    }
}

fn handle_tcp_connection(mut stream: TcpStream, ctx: Arc<ServerContext>, audio_only_port: bool) -> std::io::Result<()> {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(65)));

    let mut req_buf = Vec::with_capacity(4096);
    let mut temp = [0u8; 2048];
    let header_end = loop {
        let n = stream.read(&mut temp)?;
        if n == 0 {
            return Ok(());
        }
        req_buf.extend_from_slice(&temp[..n]);
        if let Some(pos) = find_subslice(&req_buf, b"\r\n\r\n") {
            break pos + 4;
        }
        if req_buf.len() > 32768 {
            return Ok(());
        }
    };

    let header_str = String::from_utf8_lossy(&req_buf[..header_end]).into_owned();
    let mut lines = header_str.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let raw_target = parts.next().unwrap_or("/");
    let path = raw_target.split('?').next().unwrap_or("/");

    let mut upgrade_ws = false;
    let mut ws_key = String::new();
    let mut content_len = 0usize;

    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let vt = v.trim();
            if kl == "upgrade" && vt.eq_ignore_ascii_case("websocket") {
                upgrade_ws = true;
            } else if kl == "sec-websocket-key" {
                ws_key = vt.to_string();
            } else if kl == "content-length" {
                content_len = vt.parse::<usize>().unwrap_or(0).min(65536);
            }
        }
    }

    let mut body_bytes = req_buf[header_end..].to_vec();

    // Handle WebSocket Upgrade
    if upgrade_ws && !ws_key.is_empty() {
        let accept = compute_websocket_accept(&ws_key);
        let resp = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
            accept
        );
        stream.write_all(resp.as_bytes())?;
        stream.flush()?;

        // Disable short HTTP read timeout for persistent WebSocket
        let _ = stream.set_read_timeout(None);
        let writer_stream = stream.try_clone()?;
        let sender = WsSender::new(writer_stream);
        let reader = WsReader::new(stream, body_bytes);

        if audio_only_port || path == "/ws-audio" {
            handle_audio_ws(reader, sender, ctx);
        } else if path == "/ws" {
            handle_signaling_ws(reader, sender, ctx);
        } else {
            sender.close();
        }
        return Ok(());
    }

    // Read remaining HTTP request body if POST
    while body_bytes.len() < content_len {
        let n = stream.read(&mut temp)?;
        if n == 0 {
            break;
        }
        body_bytes.extend_from_slice(&temp[..n]);
    }

    if method == "OPTIONS" {
        let resp = "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: *\r\nAccess-Control-Allow-Private-Network: true\r\nContent-Length: 0\r\n\r\n";
        stream.write_all(resp.as_bytes())?;
        return Ok(());
    }

    if audio_only_port {
        if path == "/health" {
            let json = ctx.audio_hub.status_json(None);
            return write_http_response(&mut stream, 200, "application/json; charset=utf-8", json.as_bytes());
        }
        return write_http_response(&mut stream, 404, "text/plain", b"Not Found");
    }

    // API Routes
    match path {
        "/api/health" => {
            let body = r#"{"ok":true,"engine":"discam-rust-1.1"}"#;
            return write_http_response(&mut stream, 200, "application/json; charset=utf-8", body.as_bytes());
        }
        "/api/tunnel" => {
            let url = ctx.tunnel.public_url.lock().unwrap().clone();
            let st = ctx.tunnel.status.lock().unwrap().clone();
            let body = format!(
                "{{\"url\":\"{}\",\"status\":\"{}\"}}",
                json_escape(&url),
                json_escape(&st)
            );
            return write_http_response(&mut stream, 200, "application/json; charset=utf-8", body.as_bytes());
        }
        "/api/ice-config" => {
            let body = build_ice_config_json(&ctx);
            return write_http_response(&mut stream, 200, "application/json; charset=utf-8", body.as_bytes());
        }
        "/api/turn-config" => {
            if method == "POST" {
                let req_str = String::from_utf8_lossy(&body_bytes);
                let saved = save_turn_config(&ctx.turn_config_path, &req_str);
                *ctx.cf_turn_cache.lock().unwrap() = None;
                let resp = format!("{{\"ok\":true,\"configured\":{}}}", saved);
                return write_http_response(&mut stream, 200, "application/json; charset=utf-8", resp.as_bytes());
            } else {
                let resp = read_turn_config_summary(&ctx.turn_config_path);
                return write_http_response(&mut stream, 200, "application/json; charset=utf-8", resp.as_bytes());
            }
        }
        _ => {}
    }

    // Static & SPA routes:
    // - `/panel` serves the dark Discord-style PC Streamer Panel
    // - `/` and `/sala/*` serve the Coquette Minimalist web app for her phone!
    let rel_path = if path == "/panel" || path.starts_with("/panel/") {
        "panel.html"
    } else if path == "/" || path.starts_with("/sala/") {
        "index.html"
    } else {
        path.trim_start_matches('/')
    };

    if rel_path.contains("..") {
        return write_http_response(&mut stream, 403, "text/plain", b"Forbidden");
    }

    let mut file_path = ctx.public_dir.join(rel_path);
    if !file_path.is_file() {
        file_path = ctx.public_dir.join("index.html");
    }

    match fs::read(&file_path) {
        Ok(bytes) => {
            let mime = mime_for_path(&file_path);
            write_http_response(&mut stream, 200, mime, &bytes)
        }
        Err(_) => write_http_response(&mut stream, 404, "text/plain", b"Not Found"),
    }
}

fn write_http_response(stream: &mut TcpStream, status: u16, content_type: &str, body: &[u8]) -> std::io::Result<()> {
    let status_text = match status {
        200 => "OK",
        204 => "No Content",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Error",
    };
    let header = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store, no-cache, must-revalidate\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Private-Network: true\r\nConnection: close\r\n\r\n",
        status,
        status_text,
        content_type,
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

fn mime_for_path(p: &Path) -> &'static str {
    match p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "html" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "webp" => "image/webp",
        _ => "application/octet-stream",
    }
}

// ===================== Audio WebSocket Handler =====================
fn handle_audio_ws(mut reader: WsReader, sender: WsSender, ctx: Arc<ServerContext>) {
    let cid = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    ctx.audio_hub.clients.lock().unwrap().insert(cid, sender.clone());

    let _ = sender.send_text(&ctx.audio_hub.status_json(None));

    while let Ok(msg) = reader.next_message(&sender) {
        match msg {
            WsMessage::Close => break,
            WsMessage::Text(txt) => {
                let cmd = extract_str(&txt, "type").unwrap_or_default();
                match cmd.as_str() {
                    "list-apps" => {
                        let discord = find_discord_root();
                        ctx.audio_hub.state.lock().unwrap().last_discord = discord.clone();
                        let apps = list_open_apps();
                        let apps_json: Vec<String> = apps
                            .iter()
                            .map(|a| {
                                format!(
                                    "{{\"pid\":{},\"name\":\"{}\",\"title\":\"{}\"}}",
                                    a.pid,
                                    json_escape(&a.name),
                                    json_escape(&a.title)
                                )
                            })
                            .collect();
                        let reply = format!(
                            "{{\"type\":\"apps\",\"discordDetected\":{},\"discordProcessName\":\"{}\",\"discordPid\":{},\"apps\":[{}]}}",
                            discord.found,
                            json_escape(&discord.process_name),
                            discord.root_pid,
                            apps_json.join(",")
                        );
                        let _ = sender.send_text(&reply);
                    }
                    "start" => {
                        let mode = extract_str(&txt, "mode").unwrap_or_else(|| "exclude-discord".into());
                        let pid = extract_u32(&txt, "targetPid").unwrap_or(0);
                        let err = ctx.audio_hub.start_or_restart(&mode, pid).err();
                        ctx.audio_hub.broadcast_status(err.as_deref());
                    }
                    "stop" => {
                        ctx.audio_hub.stop_capture();
                        ctx.audio_hub.broadcast_status(None);
                    }
                    _ => {}
                }
            }
            WsMessage::Binary(_) => {}
        }
    }

    let is_empty = {
        let mut clients = ctx.audio_hub.clients.lock().unwrap();
        clients.remove(&cid);
        clients.is_empty()
    };
    if is_empty {
        ctx.audio_hub.stop_capture();
    }
    sender.close();
}

// ===================== WebRTC Signaling WebSocket Handler =====================
fn handle_signaling_ws(mut reader: WsReader, sender: WsSender, ctx: Arc<ServerContext>) {
    let peer_id = gen_peer_id();
    let mut current_room: Option<String> = None;

    let _ = sender.send_text(&format!("{{\"type\":\"welcome\",\"peerId\":\"{}\"}}", peer_id));

    while let Ok(msg) = reader.next_message(&sender) {
        let WsMessage::Text(txt) = msg else {
            if matches!(msg, WsMessage::Close) {
                break;
            }
            continue;
        };

        let msg_type = extract_str(&txt, "type").unwrap_or_default();
        match msg_type.as_str() {
            "join" => {
                if let Some(old_room) = current_room.take() {
                    leave_room(&ctx, &old_room, &peer_id);
                }

                let room_id = sanitize_room_id(&extract_str(&txt, "roomId").unwrap_or_default());
                let name = sanitize_name(&extract_str(&txt, "name").unwrap_or_default());
                let dev_raw = extract_str(&txt, "device").unwrap_or_default();
                let device = match dev_raw.as_str() {
                    "ios" | "mobile" => dev_raw,
                    _ => "desktop".to_string(),
                };
                let now_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);

                let new_peer = Peer {
                    id: peer_id.clone(),
                    name,
                    device,
                    is_streaming: false,
                    stream_meta: None,
                    joined_at: now_ms,
                    ws: sender.clone(),
                };

                let (state_json, join_broadcast, targets) = {
                    let mut rooms = ctx.rooms.lock().unwrap();
                    let room = rooms.entry(room_id.clone()).or_default();
                    room.insert(peer_id.clone(), new_peer.clone());

                    let summaries: Vec<String> = room.values().map(|p| p.summary_json()).collect();
                    let state_msg = format!(
                        "{{\"type\":\"room-state\",\"roomId\":\"{}\",\"selfId\":\"{}\",\"peers\":[{}]}}",
                        json_escape(&room_id),
                        json_escape(&peer_id),
                        summaries.join(",")
                    );
                    let joined_msg = format!("{{\"type\":\"peer-joined\",\"peer\":{}}}", new_peer.summary_json());
                    let other_senders: Vec<WsSender> = room
                        .values()
                        .filter(|p| p.id != peer_id)
                        .map(|p| p.ws.clone())
                        .collect();
                    (state_msg, joined_msg, other_senders)
                };

                current_room = Some(room_id);
                let _ = sender.send_text(&state_json);
                for s in targets {
                    let _ = s.send_text(&join_broadcast);
                }
            }

            "stream-started" | "stream-meta-updated" => {
                let Some(ref r_id) = current_room else { continue };
                let meta_raw = extract_raw(&txt, "meta").unwrap_or_default();
                let meta = StreamMeta {
                    label: extract_str(&meta_raw, "label").unwrap_or_else(|| "Tela compartilhada".into()),
                    resolution: extract_str(&meta_raw, "resolution").unwrap_or_else(|| "720p".into()),
                    fps: extract_u32(&meta_raw, "fps").unwrap_or(60),
                    discord_muted: extract_bool(&meta_raw, "discordMuted").unwrap_or(false),
                    audio_source: extract_str(&meta_raw, "audioSource").unwrap_or_else(|| "exclude-discord".into()),
                    has_audio: extract_bool(&meta_raw, "hasAudio").unwrap_or(true),
                };

                let mut broadcast_msg = String::new();
                let mut targets = Vec::new();
                {
                    let mut rooms = ctx.rooms.lock().unwrap();
                    if let Some(room) = rooms.get_mut(r_id) {
                        if let Some(peer) = room.get_mut(&peer_id) {
                            peer.is_streaming = true;
                            let pname = peer.name.clone();
                            let mjson = meta.to_json();
                            peer.stream_meta = Some(meta);

                            broadcast_msg = if msg_type == "stream-started" {
                                format!(
                                    "{{\"type\":\"stream-started\",\"streamerId\":\"{}\",\"streamerName\":\"{}\",\"meta\":{}}}",
                                    json_escape(&peer_id),
                                    json_escape(&pname),
                                    mjson
                                )
                            } else {
                                format!(
                                    "{{\"type\":\"stream-meta-updated\",\"streamerId\":\"{}\",\"meta\":{}}}",
                                    json_escape(&peer_id),
                                    mjson
                                )
                            };
                            targets = room.values().map(|p| p.ws.clone()).collect();
                        }
                    }
                }
                for s in targets {
                    let _ = s.send_text(&broadcast_msg);
                }
            }

            "stream-stopped" => {
                let Some(ref r_id) = current_room else { continue };
                let mut targets = Vec::new();
                {
                    let mut rooms = ctx.rooms.lock().unwrap();
                    if let Some(room) = rooms.get_mut(r_id) {
                        if let Some(peer) = room.get_mut(&peer_id) {
                            peer.is_streaming = false;
                            peer.stream_meta = None;
                            targets = room.values().map(|p| p.ws.clone()).collect();
                        }
                    }
                }
                let stop_msg = format!(
                    "{{\"type\":\"stream-stopped\",\"streamerId\":\"{}\"}}",
                    json_escape(&peer_id)
                );
                for s in targets {
                    let _ = s.send_text(&stop_msg);
                }
            }

            "watch-request" => {
                let Some(ref r_id) = current_room else { continue };
                let streamer_id = extract_str(&txt, "streamerId").unwrap_or_default();
                let mut target_ws = None;
                let mut payload = String::new();
                {
                    let rooms = ctx.rooms.lock().unwrap();
                    if let Some(room) = rooms.get(r_id) {
                        if let (Some(viewer), Some(streamer)) = (room.get(&peer_id), room.get(&streamer_id)) {
                            if streamer.is_streaming {
                                target_ws = Some(streamer.ws.clone());
                                payload = format!(
                                    "{{\"type\":\"viewer-request\",\"viewerId\":\"{}\",\"viewerName\":\"{}\",\"viewerDevice\":\"{}\"}}",
                                    json_escape(&peer_id),
                                    json_escape(&viewer.name),
                                    json_escape(&viewer.device)
                                );
                            }
                        }
                    }
                }
                if let Some(ws) = target_ws {
                    let _ = ws.send_text(&payload);
                }
            }

            "watch-stop" => {
                let Some(ref r_id) = current_room else { continue };
                let streamer_id = extract_str(&txt, "streamerId").unwrap_or_default();
                let target_ws = {
                    let rooms = ctx.rooms.lock().unwrap();
                    rooms
                        .get(r_id)
                        .and_then(|r| r.get(&streamer_id))
                        .map(|s| s.ws.clone())
                };
                if let Some(ws) = target_ws {
                    let _ = ws.send_text(&format!(
                        "{{\"type\":\"viewer-left\",\"viewerId\":\"{}\"}}",
                        json_escape(&peer_id)
                    ));
                }
            }

            "signal" => {
                let Some(ref r_id) = current_room else { continue };
                let target_id = extract_str(&txt, "targetId").unwrap_or_default();
                let role = extract_str(&txt, "role").unwrap_or_default();
                let Some(data_raw) = extract_raw(&txt, "data") else { continue };

                let target_ws = {
                    let rooms = ctx.rooms.lock().unwrap();
                    rooms
                        .get(r_id)
                        .and_then(|r| r.get(&target_id))
                        .map(|t| t.ws.clone())
                };

                if let Some(ws) = target_ws {
                    let relay = format!(
                        "{{\"type\":\"signal\",\"fromId\":\"{}\",\"role\":\"{}\",\"data\":{}}}",
                        json_escape(&peer_id),
                        json_escape(&role),
                        data_raw
                    );
                    let _ = ws.send_text(&relay);

                    // Companion mDNS (*.local) -> real LAN IPv4 candidate injection for instant same-Wi-Fi P2P!
                    if role == "streamer" && data_raw.contains(".local ") && data_raw.contains(" typ host") {
                        for ip in &ctx.lan_ips {
                            if let Some(rewritten_data) = replace_mdns_local_with_ip(&data_raw, ip) {
                                let extra = format!(
                                    "{{\"type\":\"signal\",\"fromId\":\"{}\",\"role\":\"{}\",\"data\":{}}}",
                                    json_escape(&peer_id),
                                    json_escape(&role),
                                    rewritten_data
                                );
                                let _ = ws.send_text(&extra);
                            }
                        }
                    }
                }
            }

            _ => {}
        }
    }

    if let Some(r_id) = current_room {
        leave_room(&ctx, &r_id, &peer_id);
    }
    sender.close();
}

fn leave_room(ctx: &ServerContext, room_id: &str, peer_id: &str) {
    let mut was_streaming = false;
    let mut targets = Vec::new();
    {
        let mut rooms = ctx.rooms.lock().unwrap();
        if let Some(room) = rooms.get_mut(room_id) {
            if let Some(removed) = room.remove(peer_id) {
                was_streaming = removed.is_streaming;
            }
            if room.is_empty() {
                rooms.remove(room_id);
            } else {
                targets = room.values().map(|p| p.ws.clone()).collect();
            }
        }
    }

    if was_streaming {
        let stop_msg = format!(
            "{{\"type\":\"stream-stopped\",\"streamerId\":\"{}\"}}",
            json_escape(peer_id)
        );
        for s in &targets {
            let _ = s.send_text(&stop_msg);
        }
    }
    let left_msg = format!(
        "{{\"type\":\"peer-left\",\"peerId\":\"{}\"}}",
        json_escape(peer_id)
    );
    for s in targets {
        let _ = s.send_text(&left_msg);
    }
}

// ===================== TURN & Network Helpers =====================
fn build_ice_config_json(ctx: &ServerContext) -> String {
    let raw = fs::read_to_string(&ctx.turn_config_path).unwrap_or_default();
    let provider = extract_str(&raw, "provider").unwrap_or_else(|| "standard".into());
    let urls = extract_str(&raw, "urls").unwrap_or_default();
    let username = extract_str(&raw, "username").unwrap_or_default();
    let credential = extract_str(&raw, "credential").unwrap_or_default();
    let cf_key_id = extract_str(&raw, "cfKeyId").unwrap_or_default();
    let cf_api_token = extract_str(&raw, "cfApiToken").unwrap_or_default();

    // 1) Cloudflare Realtime TURN (São Paulo ~15ms) via Windows built-in curl.exe
    if provider == "cloudflare" && !cf_key_id.is_empty() && !cf_api_token.is_empty() {
        let cache_key = format!("{}:{}", cf_key_id, cf_api_token.len());
        if let Ok(guard) = ctx.cf_turn_cache.lock() {
            if let Some((k, cached_json, exp)) = &*guard {
                if k == &cache_key && Instant::now() < *exp {
                    return cached_json.clone();
                }
            }
        }

        if let Some(cf_ice) = fetch_cloudflare_turn(&cf_key_id, &cf_api_token) {
            let full = format!("{{\"iceServers\":{},\"hasCustomTurn\":true}}", cf_ice);
            if let Ok(mut guard) = ctx.cf_turn_cache.lock() {
                *guard = Some((cache_key, full.clone(), Instant::now() + Duration::from_secs(6 * 3600)));
            }
            return full;
        }
    }

    // 2) Standard TURN (ExpressTURN / Metered) with UDP prioritized strictly ahead of TCP
    if !urls.is_empty() && !username.is_empty() && !credential.is_empty() {
        let mut udp_list = Vec::new();
        let mut tcp_list = Vec::new();
        for item in urls.split([',', '\n']) {
            let mut u = item.trim().to_string();
            if u.is_empty() {
                continue;
            }
            if !u.starts_with("turn:") && !u.starts_with("turns:") && !u.starts_with("stun:") {
                u = format!("turn:{}", u);
            }
            if u.starts_with("turn:") && !u.contains('?') {
                udp_list.push(format!("\"{}?transport=udp\"", json_escape(&u)));
                tcp_list.push(format!("\"{}?transport=tcp\"", json_escape(&u)));
            } else if u.contains("transport=tcp") || u.starts_with("turns:") {
                tcp_list.push(format!("\"{}\"", json_escape(&u)));
            } else {
                udp_list.push(format!("\"{}\"", json_escape(&u)));
            }
        }

        let mut servers = vec![
            r#"{"urls":"stun:stun.cloudflare.com:3478"}"#.to_string(),
            r#"{"urls":"stun:stun.l.google.com:19302"}"#.to_string(),
        ];
        if !udp_list.is_empty() {
            servers.push(format!(
                "{{\"urls\":[{}],\"username\":\"{}\",\"credential\":\"{}\"}}",
                udp_list.join(","),
                json_escape(&username),
                json_escape(&credential)
            ));
        }
        if !tcp_list.is_empty() {
            servers.push(format!(
                "{{\"urls\":[{}],\"username\":\"{}\",\"credential\":\"{}\"}}",
                tcp_list.join(","),
                json_escape(&username),
                json_escape(&credential)
            ));
        }
        return format!("{{\"iceServers\":[{}],\"hasCustomTurn\":true}}", servers.join(","));
    }

    r#"{"iceServers":[{"urls":"stun:stun.cloudflare.com:3478"},{"urls":"stun:stun.l.google.com:19302"}],"hasCustomTurn":false}"#.into()
}

fn fetch_cloudflare_turn(key_id: &str, api_token: &str) -> Option<String> {
    let url = format!(
        "https://rtc.live.cloudflare.com/v1/turn/keys/{}/credentials/generate-ice-servers",
        key_id.trim()
    );
    let output = Command::new("curl.exe")
        .args([
            "-s",
            "--max-time",
            "6",
            "-X",
            "POST",
            &url,
            "-H",
            &format!("Authorization: Bearer {}", api_token.trim()),
            "-H",
            "Content-Type: application/json",
            "-d",
            r#"{"ttl":43200}"#,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }
    let body = String::from_utf8_lossy(&output.stdout);
    extract_raw(&body, "iceServers")
}

fn save_turn_config(path: &Path, req_json: &str) -> bool {
    let provider = extract_str(req_json, "provider").unwrap_or_else(|| "standard".into());
    let urls = extract_str(req_json, "urls").unwrap_or_default();
    let username = extract_str(req_json, "username").unwrap_or_default();
    let credential = extract_str(req_json, "credential").unwrap_or_default();
    let cf_key_id = extract_str(req_json, "cfKeyId").unwrap_or_default();
    let cf_api_token = extract_str(req_json, "cfApiToken").unwrap_or_default();

    let formatted = format!(
        "{{\n  \"provider\": \"{}\",\n  \"urls\": \"{}\",\n  \"username\": \"{}\",\n  \"credential\": \"{}\",\n  \"cfKeyId\": \"{}\",\n  \"cfApiToken\": \"{}\"\n}}\n",
        json_escape(&provider),
        json_escape(&urls),
        json_escape(&username),
        json_escape(&credential),
        json_escape(&cf_key_id),
        json_escape(&cf_api_token)
    );
    let _ = fs::write(path, formatted);

    if provider == "cloudflare" {
        !cf_key_id.is_empty() && !cf_api_token.is_empty()
    } else {
        !urls.is_empty() && !username.is_empty() && !credential.is_empty()
    }
}

fn read_turn_config_summary(path: &Path) -> String {
    let raw = fs::read_to_string(path).unwrap_or_default();
    let provider = extract_str(&raw, "provider").unwrap_or_else(|| "standard".into());
    let urls = extract_str(&raw, "urls").unwrap_or_default();
    let username = extract_str(&raw, "username").unwrap_or_default();
    let credential = extract_str(&raw, "credential").unwrap_or_default();
    let cf_key_id = extract_str(&raw, "cfKeyId").unwrap_or_default();
    let cf_api_token = extract_str(&raw, "cfApiToken").unwrap_or_default();

    let configured = if provider == "cloudflare" {
        !cf_key_id.is_empty() && !cf_api_token.is_empty()
    } else {
        !urls.is_empty() && !username.is_empty() && !credential.is_empty()
    };

    format!(
        "{{\"provider\":\"{}\",\"urls\":\"{}\",\"username\":\"{}\",\"cfKeyId\":\"{}\",\"hasCredential\":{},\"configured\":{}}}",
        json_escape(&provider),
        json_escape(&urls),
        json_escape(&username),
        json_escape(&cf_key_id),
        !credential.is_empty() || !cf_api_token.is_empty(),
        configured
    )
}

fn detect_private_lan_ips() -> Vec<String> {
    let mut ips = Vec::new();
    // UDP connect trick to discover primary outbound private LAN IPv4 without extra crates
    if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("8.8.8.8:80").is_ok() {
            if let Ok(local) = sock.local_addr() {
                let s = local.ip().to_string();
                if s.starts_with("192.168.") || s.starts_with("10.") || s.starts_with("172.") {
                    ips.push(s);
                }
            }
        }
    }
    ips
}

fn replace_mdns_local_with_ip(data_json: &str, ip: &str) -> Option<String> {
    let local_idx = data_json.find(".local ")?;
    let prefix = &data_json[..local_idx];
    let start = prefix.rfind(' ')? + 1;
    let token = &data_json[start..local_idx];
    if token.is_empty() || !token.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
        return None;
    }
    let mut out = String::with_capacity(data_json.len());
    out.push_str(&data_json[..start]);
    out.push_str(ip);
    out.push_str(&data_json[local_idx + 6..]);
    Some(out)
}

fn sanitize_room_id(raw: &str) -> String {
    let s: String = raw
        .chars()
        .map(|c| c.to_ascii_lowercase())
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(32)
        .collect();
    if s.is_empty() {
        "sala-principal".into()
    } else {
        s
    }
}

fn sanitize_name(raw: &str) -> String {
    let s = raw.trim().chars().take(28).collect::<String>();
    if s.is_empty() {
        "Transmissor".into()
    } else {
        s
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}
