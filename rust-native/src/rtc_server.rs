//! Unified Native Rust WebRTC Broadcaster (`webrtc-rs`) + HTTP/WebSocket Room Server.
//! Speaks 100% standard WebRTC (H.264 + Opus + STUN + TURN) directly to her Coquette Web App
//! on Safari iOS (iPhone 8+) and Chrome/Android — zero browser needed on the PC!

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::Mutex as AsyncMutex;
use webrtc::api::interceptor_registry::register_default_interceptors;
use webrtc::api::media_engine::{MediaEngine, MIME_TYPE_H264, MIME_TYPE_OPUS};
use webrtc::api::APIBuilder;
use webrtc::ice_transport::ice_candidate::{RTCIceCandidate, RTCIceCandidateInit};
use webrtc::ice_transport::ice_connection_state::RTCIceConnectionState;
use webrtc::ice_transport::ice_credential_type::RTCIceCredentialType;
use webrtc::ice_transport::ice_server::RTCIceServer;
use webrtc::interceptor::registry::Registry;
use webrtc::media::Sample;
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::rtp_transceiver::rtp_codec::{
    RTCRtpCodecCapability, RTCRtpCodecParameters, RTPCodecType,
};
use webrtc::rtp_transceiver::RTCPFeedback;
use webrtc::track::track_local::track_local_static_sample::TrackLocalStaticSample;
use webrtc::track::track_local::TrackLocal;

use crate::tunnel::TunnelManager;
use crate::ws::{compute_websocket_accept, WsMessage, WsReader, WsSender};

const CREATE_NO_WINDOW: u32 = 0x08000000;
pub const HOST_PEER_ID: &str = "host-pc";

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn gen_peer_id() -> String {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!("v{:x}{:04x}", n, ts & 0xFFFF)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamMeta {
    pub label: String,
    pub resolution: String,
    pub fps: u32,
    pub discord_muted: bool,
    pub audio_source: String,
    pub has_audio: bool,
}

#[derive(Clone, Debug)]
pub struct MemberSummary {
    #[allow(dead_code)]
    pub id: String,
    pub name: String,
    pub device: String,
    pub is_streaming: bool,
}

struct ViewerPeer {
    id: String,
    name: String,
    device: String,
    joined_at: u64,
    ws: WsSender,
}

struct ViewerRtcSession {
    pc: Arc<RTCPeerConnection>,
    video_track: Arc<TrackLocalStaticSample>,
    audio_track: Arc<TrackLocalStaticSample>,
    media_ready: Arc<AtomicBool>,
    awaiting_first_idr: Arc<AtomicBool>,
    remote_set: bool,
    pending_candidates: Vec<RTCIceCandidateInit>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnConfigFile {
    #[serde(default = "default_provider")]
    pub provider: String,
    #[serde(default)]
    pub urls: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub credential: String,
    #[serde(default)]
    pub cf_key_id: String,
    #[serde(default)]
    pub cf_api_token: String,
}

fn default_provider() -> String {
    "standard".into()
}

impl TurnConfigFile {
    pub fn is_configured(&self) -> bool {
        if self.provider == "cloudflare" {
            !self.cf_key_id.trim().is_empty() && !self.cf_api_token.trim().is_empty()
        } else {
            !self.urls.trim().is_empty()
                && !self.username.trim().is_empty()
                && !self.credential.trim().is_empty()
        }
    }
}

pub struct NativeHub {
    pub public_dir: PathBuf,
    pub turn_config_path: PathBuf,
    pub tunnel: Arc<TunnelManager>,
    pub rt_handle: tokio::runtime::Handle,

    pub host_name: Mutex<String>,
    pub room_id: Mutex<String>,
    pub host_streaming: AtomicBool,
    pub host_meta: Mutex<Option<StreamMeta>>,
    pub force_idr: Arc<AtomicBool>,
    pub active_webrtc_viewers: Arc<AtomicUsize>,
    pub video_samples_sent: AtomicUsize,
    pub dbg_enc_ok: AtomicUsize,
    pub dbg_cap_frames: AtomicUsize,
    pub dbg_enc_pkts: AtomicUsize,
    pub dbg_idr_pkts: AtomicUsize,
    pub local_ice_only: AtomicBool,

    last_idr_au: Mutex<Option<Bytes>>,
    pub e2e_report: Mutex<Option<Value>>,

    viewers: Mutex<HashMap<String, ViewerPeer>>,
    rtc_sessions: AsyncMutex<HashMap<String, ViewerRtcSession>>,
    early_candidates: Mutex<HashMap<String, Vec<RTCIceCandidateInit>>>,
    cf_turn_cache: Mutex<Option<(String, Vec<RTCIceServer>, Instant)>>,
}

fn video_rtcp_feedback() -> Vec<RTCPFeedback> {
    vec![
        RTCPFeedback {
            typ: "goog-remb".to_owned(),
            parameter: "".to_owned(),
        },
        RTCPFeedback {
            typ: "ccm".to_owned(),
            parameter: "fir".to_owned(),
        },
        RTCPFeedback {
            typ: "nack".to_owned(),
            parameter: "".to_owned(),
        },
        RTCPFeedback {
            typ: "nack".to_owned(),
            parameter: "pli".to_owned(),
        },
    ]
}

/// Registers ONLY H.264 (Constrained Baseline / Baseline, packetization-mode=1) and Stereo Opus!
/// Prevents Brave/Chrome/Android from negotiating VP8/VP9/AV1 when our native GPU encoder emits H.264.
fn register_discam_codecs(m: &mut MediaEngine) -> webrtc::error::Result<()> {
    m.register_codec(
        RTCRtpCodecParameters {
            capability: RTCRtpCodecCapability {
                mime_type: MIME_TYPE_OPUS.to_owned(),
                clock_rate: 48000,
                channels: 2,
                sdp_fmtp_line: "minptime=10;useinbandfec=1".to_owned(),
                rtcp_feedback: vec![],
            },
            payload_type: 111,
            ..Default::default()
        },
        RTPCodecType::Audio,
    )?;

    let fb = video_rtcp_feedback();
    m.register_codec(
        RTCRtpCodecParameters {
            capability: RTCRtpCodecCapability {
                mime_type: MIME_TYPE_H264.to_owned(),
                clock_rate: 90000,
                channels: 0,
                sdp_fmtp_line:
                    "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f"
                        .to_owned(),
                rtcp_feedback: fb.clone(),
            },
            payload_type: 102,
            ..Default::default()
        },
        RTPCodecType::Video,
    )?;

    m.register_codec(
        RTCRtpCodecParameters {
            capability: RTCRtpCodecCapability {
                mime_type: MIME_TYPE_H264.to_owned(),
                clock_rate: 90000,
                channels: 0,
                sdp_fmtp_line:
                    "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42001f"
                        .to_owned(),
                rtcp_feedback: fb.clone(),
            },
            payload_type: 125,
            ..Default::default()
        },
        RTPCodecType::Video,
    )?;

    m.register_codec(
        RTCRtpCodecParameters {
            capability: RTCRtpCodecCapability {
                mime_type: MIME_TYPE_H264.to_owned(),
                clock_rate: 90000,
                channels: 0,
                sdp_fmtp_line:
                    "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=4d001f"
                        .to_owned(),
                rtcp_feedback: fb.clone(),
            },
            payload_type: 124,
            ..Default::default()
        },
        RTPCodecType::Video,
    )?;

    m.register_codec(
        RTCRtpCodecParameters {
            capability: RTCRtpCodecCapability {
                mime_type: MIME_TYPE_H264.to_owned(),
                clock_rate: 90000,
                channels: 0,
                sdp_fmtp_line:
                    "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=64001f"
                        .to_owned(),
                rtcp_feedback: fb,
            },
            payload_type: 123,
            ..Default::default()
        },
        RTPCodecType::Video,
    )?;

    Ok(())
}

fn create_viewer_tracks() -> (Arc<TrackLocalStaticSample>, Arc<TrackLocalStaticSample>) {
    let video_track = Arc::new(TrackLocalStaticSample::new(
        RTCRtpCodecCapability {
            mime_type: MIME_TYPE_H264.to_owned(),
            clock_rate: 90000,
            channels: 0,
            sdp_fmtp_line:
                "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f"
                    .to_owned(),
            rtcp_feedback: video_rtcp_feedback(),
        },
        "video".to_owned(),
        "discam-stream".to_owned(),
    ));

    let audio_track = Arc::new(TrackLocalStaticSample::new(
        RTCRtpCodecCapability {
            mime_type: MIME_TYPE_OPUS.to_owned(),
            clock_rate: 48000,
            channels: 2,
            sdp_fmtp_line: "minptime=10;useinbandfec=1".to_owned(),
            rtcp_feedback: vec![],
        },
        "audio".to_owned(),
        "discam-stream".to_owned(),
    ));

    (video_track, audio_track)
}

impl NativeHub {
    pub fn new(
        root_dir: PathBuf,
        tunnel: Arc<TunnelManager>,
        rt_handle: tokio::runtime::Handle,
    ) -> Arc<Self> {
        Arc::new(Self {
            public_dir: root_dir.join("public"),
            turn_config_path: root_dir.join("turn-config.json"),
            tunnel,
            rt_handle,
            host_name: Mutex::new(
                std::env::var("DISCAM_NAME")
                    .ok()
                    .map(|s| s.trim().chars().take(28).collect::<String>())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Host".to_string()),
            ),
            room_id: Mutex::new("sala-principal".into()),
            host_streaming: AtomicBool::new(false),
            host_meta: Mutex::new(None),
            force_idr: Arc::new(AtomicBool::new(true)),
            active_webrtc_viewers: Arc::new(AtomicUsize::new(0)),
            video_samples_sent: AtomicUsize::new(0),
            dbg_enc_ok: AtomicUsize::new(0),
            dbg_cap_frames: AtomicUsize::new(0),
            dbg_enc_pkts: AtomicUsize::new(0),
            dbg_idr_pkts: AtomicUsize::new(0),
            local_ice_only: AtomicBool::new(false),
            last_idr_au: Mutex::new(None),
            e2e_report: Mutex::new(None),
            viewers: Mutex::new(HashMap::new()),
            rtc_sessions: AsyncMutex::new(HashMap::new()),
            early_candidates: Mutex::new(HashMap::new()),
            cf_turn_cache: Mutex::new(None),
        })
    }

    pub async fn broadcast_video_sample(&self, data: Bytes, is_idr: bool, duration: Duration) {
        if is_idr {
            if let Ok(mut guard) = self.last_idr_au.lock() {
                *guard = Some(data.clone());
            }
        }

        let targets: Vec<(Arc<TrackLocalStaticSample>, Arc<AtomicBool>, Arc<AtomicBool>)> = {
            let sessions = self.rtc_sessions.lock().await;
            sessions
                .values()
                .map(|s| {
                    (
                        s.video_track.clone(),
                        s.media_ready.clone(),
                        s.awaiting_first_idr.clone(),
                    )
                })
                .collect()
        };

        for (vtrack, ready, need_idr) in targets {
            if !ready.load(Ordering::Relaxed) {
                continue;
            }
            if need_idr.load(Ordering::Relaxed) {
                if is_idr {
                    need_idr.store(false, Ordering::SeqCst);
                } else {
                    self.force_idr.store(true, Ordering::SeqCst);
                    continue;
                }
            }
            if vtrack
                .write_sample(&Sample {
                    data: data.clone(),
                    duration,
                    ..Default::default()
                })
                .await
                .is_ok()
            {
                self.video_samples_sent.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    pub async fn broadcast_audio_sample(&self, data: Bytes, duration: Duration) {
        let targets: Vec<(Arc<TrackLocalStaticSample>, Arc<AtomicBool>)> = {
            let sessions = self.rtc_sessions.lock().await;
            sessions
                .values()
                .map(|s| (s.audio_track.clone(), s.media_ready.clone()))
                .collect()
        };

        for (atrack, ready) in targets {
            if !ready.load(Ordering::Relaxed) {
                continue;
            }
            let _ = atrack
                .write_sample(&Sample {
                    data: data.clone(),
                    duration,
                    ..Default::default()
                })
                .await;
        }
    }

    pub fn load_turn_config(&self) -> TurnConfigFile {
        fs::read_to_string(&self.turn_config_path)
            .ok()
            .and_then(|s| serde_json::from_str::<TurnConfigFile>(&s).ok())
            .unwrap_or_default()
    }

    pub fn members_snapshot(&self) -> Vec<MemberSummary> {
        let mut out = Vec::new();
        out.push(MemberSummary {
            id: HOST_PEER_ID.into(),
            name: self.host_name.lock().unwrap().clone(),
            device: "PC (Rust)".into(),
            is_streaming: self.host_streaming.load(Ordering::Relaxed),
        });
        if let Ok(vmap) = self.viewers.lock() {
            for v in vmap.values() {
                out.push(MemberSummary {
                    id: v.id.clone(),
                    name: v.name.clone(),
                    device: match v.device.as_str() {
                        "ios" => "iPhone".into(),
                        "mobile" => "Celular".into(),
                        _ => "Web".into(),
                    },
                    is_streaming: false,
                });
            }
        }
        out
    }

    pub fn notify_stream_started(self: &Arc<Self>, meta: StreamMeta) {
        self.host_streaming.store(true, Ordering::SeqCst);
        *self.host_meta.lock().unwrap() = Some(meta.clone());
        self.force_idr.store(true, Ordering::SeqCst);

        let streamer_name = self.host_name.lock().unwrap().clone();
        let msg = json!({
            "type": "stream-started",
            "streamerId": HOST_PEER_ID,
            "streamerName": streamer_name,
            "meta": meta,
        })
        .to_string();

        self.broadcast_to_viewers(&msg);
    }

    pub fn notify_stream_meta_updated(&self, meta: StreamMeta) {
        if !self.host_streaming.load(Ordering::Relaxed) {
            return;
        }
        *self.host_meta.lock().unwrap() = Some(meta.clone());
        let msg = json!({
            "type": "stream-meta-updated",
            "streamerId": HOST_PEER_ID,
            "meta": meta,
        })
        .to_string();
        self.broadcast_to_viewers(&msg);
    }

    pub fn notify_stream_stopped(self: &Arc<Self>) {
        self.host_streaming.store(false, Ordering::SeqCst);
        *self.host_meta.lock().unwrap() = None;

        let msg = json!({
            "type": "stream-stopped",
            "streamerId": HOST_PEER_ID,
        })
        .to_string();
        self.broadcast_to_viewers(&msg);

        let hub = self.clone();
        self.rt_handle.spawn(async move {
            let mut sessions = hub.rtc_sessions.lock().await;
            for (_, s) in sessions.drain() {
                let _ = s.pc.close().await;
            }
            hub.active_webrtc_viewers.store(0, Ordering::Relaxed);
        });
    }

    fn broadcast_to_viewers(&self, text: &str) {
        if let Ok(vmap) = self.viewers.lock() {
            for v in vmap.values() {
                let _ = v.ws.send_text(text);
            }
        }
    }

    fn build_rtc_ice_servers(&self) -> Vec<RTCIceServer> {
        if self.local_ice_only.load(Ordering::Relaxed) {
            return Vec::new();
        }
        let cfg = self.load_turn_config();

        if cfg.provider == "cloudflare"
            && !cfg.cf_key_id.trim().is_empty()
            && !cfg.cf_api_token.trim().is_empty()
        {
            let key = format!("{}:{}", cfg.cf_key_id, cfg.cf_api_token.len());
            if let Ok(guard) = self.cf_turn_cache.lock() {
                if let Some((k, servers, exp)) = &*guard {
                    if k == &key && Instant::now() < *exp {
                        return servers.clone();
                    }
                }
            }
            if let Some(servers) = fetch_cloudflare_ice_servers(&cfg.cf_key_id, &cfg.cf_api_token) {
                if let Ok(mut guard) = self.cf_turn_cache.lock() {
                    *guard = Some((key, servers.clone(), Instant::now() + Duration::from_secs(6 * 3600)));
                }
                return servers;
            }
        }

        let mut list = vec![
            RTCIceServer {
                urls: vec!["stun:stun.cloudflare.com:3478".into()],
                ..Default::default()
            },
            RTCIceServer {
                urls: vec!["stun:stun.l.google.com:19302".into()],
                ..Default::default()
            },
        ];

        if !cfg.urls.trim().is_empty()
            && !cfg.username.trim().is_empty()
            && !cfg.credential.trim().is_empty()
        {
            let mut udp_urls = Vec::new();
            let mut tcp_urls = Vec::new();
            for raw_u in cfg.urls.split([',', '\n']) {
                let mut u = raw_u.trim().to_string();
                if u.is_empty() {
                    continue;
                }
                if !u.starts_with("turn:") && !u.starts_with("turns:") && !u.starts_with("stun:") {
                    u = format!("turn:{}", u);
                }
                if u.starts_with("turn:") && !u.contains('?') {
                    udp_urls.push(format!("{}?transport=udp", u));
                    tcp_urls.push(format!("{}?transport=tcp", u));
                } else if u.contains("transport=tcp") || u.starts_with("turns:") {
                    tcp_urls.push(u);
                } else {
                    udp_urls.push(u);
                }
            }

            if !udp_urls.is_empty() {
                list.push(RTCIceServer {
                    urls: udp_urls,
                    username: cfg.username.clone(),
                    credential: cfg.credential.clone(),
                    credential_type: RTCIceCredentialType::Password,
                });
            }
            if !tcp_urls.is_empty() {
                list.push(RTCIceServer {
                    urls: tcp_urls,
                    username: cfg.username,
                    credential: cfg.credential,
                    credential_type: RTCIceCredentialType::Password,
                });
            }
        }

        list
    }

    pub async fn self_test_webrtc_offer(&self) -> Result<(usize, usize), String> {
        let mut m = MediaEngine::default();
        register_discam_codecs(&mut m).map_err(|e| e.to_string())?;
        let registry = register_default_interceptors(Registry::new(), &mut m).map_err(|e| e.to_string())?;
        let api = APIBuilder::new()
            .with_media_engine(m)
            .with_interceptor_registry(registry)
            .build();

        let ice_servers = self.build_rtc_ice_servers();
        let ice_count = ice_servers.len();
        let pc = api
            .new_peer_connection(RTCConfiguration {
                ice_servers,
                ..Default::default()
            })
            .await
            .map_err(|e| format!("new_peer_connection falhou: {}", e))?;

        let (v_track, a_track) = create_viewer_tracks();
        pc.add_track(Arc::clone(&v_track) as Arc<dyn TrackLocal + Send + Sync>)
            .await
            .map_err(|e| format!("add_track video falhou: {}", e))?;
        pc.add_track(Arc::clone(&a_track) as Arc<dyn TrackLocal + Send + Sync>)
            .await
            .map_err(|e| format!("add_track audio falhou: {}", e))?;

        let offer = pc
            .create_offer(None)
            .await
            .map_err(|e| format!("create_offer falhou: {}", e))?;
        if offer.sdp.contains("VP8") || !offer.sdp.contains("H264") {
            return Err("SDP Offer contem codec incorreto (esperado apenas H264 + Opus)".into());
        }
        let sdp_len = offer.sdp.len();
        pc.set_local_description(offer)
            .await
            .map_err(|e| format!("set_local_description falhou: {}", e))?;
        let _ = pc.close().await;
        Ok((ice_count, sdp_len))
    }

    #[allow(dead_code)]
    async fn create_offer_for_viewer(self: Arc<NativeHub>, viewer_id: String, viewer_ws: WsSender) {
        if !self.host_streaming.load(Ordering::Relaxed) {
            return;
        }

        // Close any previous PeerConnection for this viewer
        {
            let mut sessions = self.rtc_sessions.lock().await;
            if let Some(old) = sessions.remove(&viewer_id) {
                let _ = old.pc.close().await;
            }
        }

        let mut m = MediaEngine::default();
        if register_discam_codecs(&mut m).is_err() {
            return;
        }

        let registry = Registry::new();
        let Ok(registry) = register_default_interceptors(registry, &mut m) else {
            return;
        };

        let api = APIBuilder::new()
            .with_media_engine(m)
            .with_interceptor_registry(registry)
            .build();

        let config = RTCConfiguration {
            ice_servers: self.build_rtc_ice_servers(),
            ..Default::default()
        };

        let pc = match api.new_peer_connection(config).await {
            Ok(p) => p,
            Err(_) => {
                let fallback_cfg = RTCConfiguration {
                    ice_servers: Vec::new(),
                    ..Default::default()
                };
                let Ok(p) = api.new_peer_connection(fallback_cfg).await else {
                    return;
                };
                p
            }
        };
        let pc = Arc::new(pc);

        // Fresh dedicated H.264 + Opus tracks per viewer (zero SRTP sequence rollover/pause bugs!)
        let (v_track, a_track) = create_viewer_tracks();
        let Ok(v_sender) = pc
            .add_track(Arc::clone(&v_track) as Arc<dyn TrackLocal + Send + Sync>)
            .await
        else {
            return;
        };
        let Ok(a_sender) = pc
            .add_track(Arc::clone(&a_track) as Arc<dyn TrackLocal + Send + Sync>)
            .await
        else {
            return;
        };

        let media_ready = Arc::new(AtomicBool::new(false));
        let awaiting_first_idr = Arc::new(AtomicBool::new(true));

        // Read RTCP packets from viewer; whenever Safari/Chrome/Android requests an IDR keyframe (PLI/FIR), force it immediately!
        let idr_flag_v = self.force_idr.clone();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 1500];
            while let Ok((pkts, _)) = v_sender.read(&mut buf).await {
                for p in pkts {
                    let dbg = format!("{:?}", p);
                    if dbg.contains("PictureLossIndication") || dbg.contains("FullIntraRequest") {
                        idr_flag_v.store(true, Ordering::SeqCst);
                    }
                }
            }
        });

        tokio::spawn(async move {
            let mut buf = vec![0u8; 1500];
            while a_sender.read(&mut buf).await.is_ok() {}
        });

        // Trickle ICE candidates to viewer (normalize empty sdpMid from webrtc-rs -> "0" for Safari iOS & Chrome!)
        let ws_cand = viewer_ws.clone();
        pc.on_ice_candidate(Box::new(move |cand: Option<RTCIceCandidate>| {
            let ws_c = ws_cand.clone();
            Box::pin(async move {
                if let Some(c) = cand {
                    if let Ok(init) = c.to_json() {
                        let sdp_mid = init
                            .sdp_mid
                            .filter(|s| !s.is_empty())
                            .or_else(|| Some("0".to_string()));
                        let sdp_mline_index = init.sdp_mline_index.or(Some(0));
                        let msg = json!({
                            "type": "signal",
                            "fromId": HOST_PEER_ID,
                            "role": "streamer",
                            "data": {
                                "candidate": {
                                    "candidate": init.candidate,
                                    "sdpMid": sdp_mid,
                                    "sdpMLineIndex": sdp_mline_index,
                                }
                            }
                        })
                        .to_string();
                        let _ = ws_c.send_text(&msg);
                    }
                }
            })
        }));

        let hub_state = self.clone();
        let vid_clone = viewer_id.clone();
        pc.on_ice_connection_state_change(Box::new(move |st: RTCIceConnectionState| {
            let hub_s = hub_state.clone();
            let v_id = vid_clone.clone();
            Box::pin(async move {
                if st == RTCIceConnectionState::Failed || st == RTCIceConnectionState::Closed {
                    let mut sessions = hub_s.rtc_sessions.lock().await;
                    if let Some(removed) = sessions.remove(&v_id) {
                        let _ = removed.pc.close().await;
                    }
                    hub_s.active_webrtc_viewers.store(sessions.len(), Ordering::Relaxed);
                }
            })
        }));

        // Open media gate ONLY when PeerConnectionState::Connected fires (both ICE AND DTLS/SRTP keys are open!),
        // so the viewer's guaranteed initial SPS+PPS+IDR keyframe is NEVER lost during DTLS handshake!
        let hub_pc_state = self.clone();
        let ready_flag = media_ready.clone();
        let first_idr_flag = awaiting_first_idr.clone();
        pc.on_peer_connection_state_change(Box::new(move |st: RTCPeerConnectionState| {
            let hub_p = hub_pc_state.clone();
            let rf = ready_flag.clone();
            let fif = first_idr_flag.clone();
            Box::pin(async move {
                if st == RTCPeerConnectionState::Connected {
                    fif.store(true, Ordering::SeqCst);
                    hub_p.force_idr.store(true, Ordering::SeqCst);
                    rf.store(true, Ordering::SeqCst);

                    let idr = hub_p.force_idr.clone();
                    tokio::spawn(async move {
                        for delay_ms in [120u64, 500, 1200] {
                            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                            idr.store(true, Ordering::SeqCst);
                        }
                    });
                }
            })
        }));

        {
            let mut sessions = self.rtc_sessions.lock().await;
            sessions.insert(
                viewer_id.clone(),
                ViewerRtcSession {
                    pc: pc.clone(),
                    video_track: v_track,
                    audio_track: a_track,
                    media_ready,
                    awaiting_first_idr,
                    remote_set: false,
                    pending_candidates: Vec::new(),
                },
            );
            self.active_webrtc_viewers.store(sessions.len(), Ordering::Relaxed);
        }

        let mut gather_done = pc.gathering_complete_promise().await;
        let Ok(offer) = pc.create_offer(None).await else {
            return;
        };
        if pc.set_local_description(offer).await.is_err() {
            return;
        }
        // Bake initial host + STUN/TURN candidates directly into the SDP Offer (up to 650ms, trickle handles any rest)
        let _ = tokio::time::timeout(Duration::from_millis(650), gather_done.recv()).await;

        if let Some(local_desc) = pc.local_description().await {
            let msg = json!({
                "type": "signal",
                "fromId": HOST_PEER_ID,
                "role": "streamer",
                "data": {
                    "sdp": {
                        "type": "offer",
                        "sdp": local_desc.sdp,
                    }
                }
            })
            .to_string();
            let _ = viewer_ws.send_text(&msg);
            self.force_idr.store(true, Ordering::SeqCst);
        }
    }

    async fn answer_viewer_offer(
        self: Arc<NativeHub>,
        viewer_id: String,
        offer_sdp: String,
        viewer_ws: WsSender,
    ) {
        if !self.host_streaming.load(Ordering::Relaxed) {
            return;
        }

        // Preserve any early trickle candidates that arrived alongside the offer
        let early_candidates = {
            let mut sessions = self.rtc_sessions.lock().await;
            if let Some(mut old) = sessions.remove(&viewer_id) {
                let cands = std::mem::take(&mut old.pending_candidates);
                let _ = old.pc.close().await;
                cands
            } else {
                Vec::new()
            }
        };

        let mut m = MediaEngine::default();
        if register_discam_codecs(&mut m).is_err() {
            return;
        }

        let registry = Registry::new();
        let Ok(registry) = register_default_interceptors(registry, &mut m) else {
            return;
        };

        let mut s = webrtc::api::setting_engine::SettingEngine::default();
        let _ = s.set_answering_dtls_role(webrtc::dtls_transport::dtls_role::DTLSRole::Client);

        let api = APIBuilder::new()
            .with_media_engine(m)
            .with_interceptor_registry(registry)
            .with_setting_engine(s)
            .build();

        let config = RTCConfiguration {
            ice_servers: self.build_rtc_ice_servers(),
            ..Default::default()
        };

        let pc = match api.new_peer_connection(config).await {
            Ok(p) => p,
            Err(_) => {
                let fallback_cfg = RTCConfiguration {
                    ice_servers: Vec::new(),
                    ..Default::default()
                };
                let Ok(p) = api.new_peer_connection(fallback_cfg).await else {
                    return;
                };
                p
            }
        };
        let pc = Arc::new(pc);

        let (v_track, a_track) = create_viewer_tracks();
        let media_ready = Arc::new(AtomicBool::new(false));
        let awaiting_first_idr = Arc::new(AtomicBool::new(true));

        let ws_cand = viewer_ws.clone();
        pc.on_ice_candidate(Box::new(move |cand: Option<RTCIceCandidate>| {
            let ws_c = ws_cand.clone();
            Box::pin(async move {
                if let Some(c) = cand {
                    if let Ok(init) = c.to_json() {
                        let sdp_mid = init
                            .sdp_mid
                            .filter(|s| !s.is_empty())
                            .or_else(|| Some("0".to_string()));
                        let sdp_mline_index = init.sdp_mline_index.or(Some(0));
                        let msg = json!({
                            "type": "signal",
                            "fromId": HOST_PEER_ID,
                            "role": "streamer",
                            "data": {
                                "candidate": {
                                    "candidate": init.candidate,
                                    "sdpMid": sdp_mid,
                                    "sdpMLineIndex": sdp_mline_index,
                                }
                            }
                        })
                        .to_string();
                        let _ = ws_c.send_text(&msg);
                    }
                }
            })
        }));

        let hub_state = self.clone();
        let vid_clone = viewer_id.clone();
        pc.on_ice_connection_state_change(Box::new(move |st: RTCIceConnectionState| {
            let hub_s = hub_state.clone();
            let v_id = vid_clone.clone();
            Box::pin(async move {
                if st == RTCIceConnectionState::Failed || st == RTCIceConnectionState::Closed {
                    let mut sessions = hub_s.rtc_sessions.lock().await;
                    if let Some(removed) = sessions.remove(&v_id) {
                        let _ = removed.pc.close().await;
                    }
                    hub_s.active_webrtc_viewers.store(sessions.len(), Ordering::Relaxed);
                }
            })
        }));

        let hub_pc_state = self.clone();
        let ready_flag = media_ready.clone();
        let first_idr_flag = awaiting_first_idr.clone();
        pc.on_peer_connection_state_change(Box::new(move |st: RTCPeerConnectionState| {
            let hub_p = hub_pc_state.clone();
            let rf = ready_flag.clone();
            let fif = first_idr_flag.clone();
            Box::pin(async move {
                if st == RTCPeerConnectionState::Connected {
                    fif.store(true, Ordering::SeqCst);
                    hub_p.force_idr.store(true, Ordering::SeqCst);
                    rf.store(true, Ordering::SeqCst);

                    let idr = hub_p.force_idr.clone();
                    tokio::spawn(async move {
                        for delay_ms in [120u64, 500, 1200] {
                            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                            idr.store(true, Ordering::SeqCst);
                        }
                    });
                }
            })
        }));

        let Ok(offer_desc) = RTCSessionDescription::offer(offer_sdp) else {
            return;
        };
        if pc.set_remote_description(offer_desc).await.is_err() {
            return;
        }

        // Attach our dedicated H.264 & Opus tracks onto the Sendonly transceivers created from the viewer's Offer!
        for t in pc.get_transceivers().await {
            if t.kind() == RTPCodecType::Video {
                let sender = t.sender().await;
                if sender
                    .replace_track(Some(Arc::clone(&v_track) as Arc<dyn TrackLocal + Send + Sync>))
                    .await
                    .is_ok()
                {
                    let idr_flag_v = self.force_idr.clone();
                    tokio::spawn(async move {
                        let mut buf = vec![0u8; 1500];
                        while let Ok((pkts, _)) = sender.read(&mut buf).await {
                            for p in pkts {
                                let dbg = format!("{:?}", p);
                                if dbg.contains("PictureLossIndication") || dbg.contains("FullIntraRequest") {
                                    idr_flag_v.store(true, Ordering::SeqCst);
                                }
                            }
                        }
                    });
                }
            } else if t.kind() == RTPCodecType::Audio {
                let sender = t.sender().await;
                if sender
                    .replace_track(Some(Arc::clone(&a_track) as Arc<dyn TrackLocal + Send + Sync>))
                    .await
                    .is_ok()
                {
                    tokio::spawn(async move {
                        let mut buf = vec![0u8; 1500];
                        while sender.read(&mut buf).await.is_ok() {}
                    });
                }
            }
        }

        for c in early_candidates {
            let _ = pc.add_ice_candidate(c).await;
        }

        {
            let mut sessions = self.rtc_sessions.lock().await;
            sessions.insert(
                viewer_id.clone(),
                ViewerRtcSession {
                    pc: pc.clone(),
                    video_track: v_track,
                    audio_track: a_track,
                    media_ready,
                    awaiting_first_idr,
                    remote_set: true,
                    pending_candidates: Vec::new(),
                },
            );
            self.active_webrtc_viewers.store(sessions.len(), Ordering::Relaxed);
        }

        // Flush any trickle candidates that arrived while we were constructing the PeerConnection!
        let queued_early = self
            .early_candidates
            .lock()
            .unwrap()
            .remove(&viewer_id)
            .unwrap_or_default();
        for c in queued_early {
            let _ = pc.add_ice_candidate(c).await;
        }

        let mut gather_done = pc.gathering_complete_promise().await;
        let Ok(answer) = pc.create_answer(None).await else {
            return;
        };
        if pc.set_local_description(answer).await.is_err() {
            return;
        }
        let _ = tokio::time::timeout(Duration::from_millis(550), gather_done.recv()).await;

        if let Some(local_desc) = pc.local_description().await {
            let msg = json!({
                "type": "signal",
                "fromId": HOST_PEER_ID,
                "role": "streamer",
                "data": {
                    "sdp": {
                        "type": "answer",
                        "sdp": local_desc.sdp,
                    }
                }
            })
            .to_string();
            let _ = viewer_ws.send_text(&msg);
            self.force_idr.store(true, Ordering::SeqCst);
        }
    }

    async fn handle_viewer_signal(self: Arc<NativeHub>, viewer_id: String, data: Value, viewer_ws: WsSender) {
        if let Some(sdp_type) = data.pointer("/sdp/type").and_then(|v| v.as_str()) {
            if sdp_type == "offer" {
                if let Some(sdp_str) = data.pointer("/sdp/sdp").and_then(|v| v.as_str()) {
                    self.answer_viewer_offer(viewer_id, sdp_str.to_string(), viewer_ws)
                        .await;
                }
                return;
            }
        }

        let mut sessions = self.rtc_sessions.lock().await;
        if let Some(sdp_str) = data.pointer("/sdp/sdp").and_then(|v| v.as_str()) {
            if let Some(sess) = sessions.get_mut(&viewer_id) {
                if let Ok(ans) = RTCSessionDescription::answer(sdp_str.to_string()) {
                    if sess.pc.set_remote_description(ans).await.is_ok() {
                        sess.remote_set = true;
                        let pending = std::mem::take(&mut sess.pending_candidates);
                        for c in pending {
                            let _ = sess.pc.add_ice_candidate(c).await;
                        }
                        self.force_idr.store(true, Ordering::SeqCst);
                    }
                }
            }
        } else if let Some(cand_obj) = data.get("candidate") {
            let cand_str = cand_obj
                .get("candidate")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if cand_str.is_empty() {
                return;
            }
            let sdp_mid = cand_obj
                .get("sdpMid")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let sdp_mline_index = cand_obj
                .get("sdpMLineIndex")
                .and_then(|v| v.as_u64())
                .map(|n| n as u16);

            let init = RTCIceCandidateInit {
                candidate: cand_str,
                sdp_mid,
                sdp_mline_index,
                username_fragment: None,
            };

            if let Some(sess) = sessions.get_mut(&viewer_id) {
                if sess.remote_set {
                    let _ = sess.pc.add_ice_candidate(init).await;
                } else {
                    sess.pending_candidates.push(init);
                }
            } else {
                self.early_candidates
                    .lock()
                    .unwrap()
                    .entry(viewer_id)
                    .or_default()
                    .push(init);
            }
        }
    }

    async fn close_viewer_session(&self, viewer_id: &str) {
        let mut sessions = self.rtc_sessions.lock().await;
        if let Some(removed) = sessions.remove(viewer_id) {
            let _ = removed.pc.close().await;
        }
        self.active_webrtc_viewers.store(sessions.len(), Ordering::Relaxed);
    }
}

// ===================== HTTP & WebSocket Server =====================
pub fn start_server(hub: Arc<NativeHub>, port: u16) -> Result<(), String> {
    let listener = TcpListener::bind(("0.0.0.0", port))
        .map_err(|e| format!("Porta {} ocupada ({}). Feche instâncias anteriores do DisCAM.", port, e))?;

    // WebSocket keepalive ping thread (keeps Cloudflare Tunnel connections warm)
    let hb_hub = hub.clone();
    thread::spawn(move || loop {
        thread::sleep(Duration::from_secs(25));
        if let Ok(vmap) = hb_hub.viewers.lock() {
            for v in vmap.values() {
                let _ = v.ws.send_ping();
            }
        }
    });

    thread::spawn(move || {
        for incoming in listener.incoming().flatten() {
            let h = hub.clone();
            thread::spawn(move || {
                let _ = handle_http_or_ws(incoming, h);
            });
        }
    });

    Ok(())
}

fn handle_http_or_ws(mut stream: TcpStream, hub: Arc<NativeHub>) -> std::io::Result<()> {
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
        if let Some(pos) = req_buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if req_buf.len() > 32768 {
            return Ok(());
        }
    };

    let header_str = String::from_utf8_lossy(&req_buf[..header_end]).into_owned();
    let mut lines = header_str.lines();
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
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

    if upgrade_ws && !ws_key.is_empty() {
        let accept = compute_websocket_accept(&ws_key);
        let resp = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
            accept
        );
        stream.write_all(resp.as_bytes())?;
        stream.flush()?;

        let _ = stream.set_read_timeout(None);
        let writer_stream = stream.try_clone()?;
        let sender = WsSender::new(writer_stream);
        let reader = WsReader::new(stream, body_bytes);

        if path == "/ws" {
            handle_viewer_ws(reader, sender, hub);
        } else {
            sender.close();
        }
        return Ok(());
    }

    while body_bytes.len() < content_len {
        let n = stream.read(&mut temp)?;
        if n == 0 {
            break;
        }
        body_bytes.extend_from_slice(&temp[..n]);
    }

    if method == "OPTIONS" {
        let resp = "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: *\r\nContent-Length: 0\r\n\r\n";
        stream.write_all(resp.as_bytes())?;
        return Ok(());
    }

    match path {
        "/api/health" => {
            let b = r#"{"ok":true,"engine":"discam-native-1.2"}"#;
            return write_http(&mut stream, 200, "application/json; charset=utf-8", b.as_bytes());
        }
        "/e2e-check" => {
            let page = r#"<!doctype html><html><body>
<video id="v" autoplay muted playsinline style="width:320px;height:180px"></video>
<script type="module">
import { WebRTCManager } from '/js/webrtc.js';
const v = document.getElementById('v');
let ws;
const rtc = new WebRTCManager(
  (targetId, role, data) => ws.send(JSON.stringify({ type: 'signal', targetId, role, data })),
  {
    onRemoteStream: (stream) => {
      if (v.srcObject !== stream) v.srcObject = stream;
      v.play().catch(() => {});
    },
    onTrackUnmute: (_t, stream) => {
      if (v.srcObject !== stream) v.srcObject = stream;
      v.play().catch(() => {});
    }
  }
);
rtc.iceServers = [];
rtc._loadIceConfig = async () => {};

ws = new WebSocket(`ws://${location.host}/ws`);
ws.onopen = () => ws.send(JSON.stringify({ type: 'join', roomId: 'sala-principal', name: 'E2E-Chromium', device: 'mobile' }));
ws.onmessage = (ev) => {
  const msg = JSON.parse(ev.data);
  if (msg.type === 'room-state') {
    rtc.startWatching('host-pc');
    ws.send(JSON.stringify({ type: 'watch-request', streamerId: 'host-pc' }));
  } else if (msg.type === 'signal') {
    rtc.handleSignal(msg.fromId, msg.role, msg.data);
  }
};

const t0 = Date.now();
const timer = setInterval(async () => {
  let framesDecoded = 0, keyFramesDecoded = 0, videoBytes = 0, audioPackets = 0, codec = '';
  if (rtc.viewerPc) {
    try {
      const stats = await rtc.viewerPc.getStats();
      const codecs = new Map();
      stats.forEach(r => { if (r.type === 'codec') codecs.set(r.id, r.mimeType || ''); });
      stats.forEach(r => {
        if (r.type === 'inbound-rtp' && r.kind === 'video') {
          framesDecoded = r.framesDecoded || 0;
          keyFramesDecoded = r.keyFramesDecoded || 0;
          videoBytes = r.bytesReceived || 0;
          codec = codecs.get(r.codecId) || codec;
        } else if (r.type === 'inbound-rtp' && r.kind === 'audio') {
          audioPackets = r.packetsReceived || 0;
        }
      });
    } catch {}
  }
  const elapsed = Date.now() - t0;
  if ((v.videoWidth > 0 && framesDecoded >= 3 && audioPackets >= 2) || elapsed > 8500) {
    clearInterval(timer);
    await fetch('/api/e2e-report', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        ok: v.videoWidth > 0 && framesDecoded > 0,
        videoWidth: v.videoWidth,
        videoHeight: v.videoHeight,
        readyState: v.readyState,
        framesDecoded,
        keyFramesDecoded,
        videoBytes,
        audioPackets,
        codec,
        offerHasH264: Boolean(rtc.viewerPc?.localDescription?.sdp?.includes('H264')),
        answerHasH264: Boolean(rtc.viewerPc?.remoteDescription?.sdp?.includes('H264')),
        iceState: rtc.viewerPc ? rtc.viewerPc.iceConnectionState : 'none',
        connState: rtc.viewerPc ? rtc.viewerPc.connectionState : 'none',
        elapsedMs: elapsed
      })
    });
  }
}, 200);
</script></body></html>"#;
            return write_http(&mut stream, 200, "text/html; charset=utf-8", page.as_bytes());
        }
        "/api/e2e-report" => {
            if method == "POST" {
                if let Ok(val) = serde_json::from_slice::<Value>(&body_bytes) {
                    *hub.e2e_report.lock().unwrap() = Some(val);
                }
                return write_http(&mut stream, 200, "application/json; charset=utf-8", br#"{"ok":true}"#);
            }
        }
        "/api/tunnel" => {
            let url = hub.tunnel.public_url.lock().unwrap().clone();
            let st = hub.tunnel.status.lock().unwrap().clone();
            let b = json!({ "url": url, "status": st }).to_string();
            return write_http(&mut stream, 200, "application/json; charset=utf-8", b.as_bytes());
        }
        "/api/ice-config" => {
            let servers = hub.build_rtc_ice_servers();
            let ice_json: Vec<Value> = servers
                .into_iter()
                .map(|s| {
                    if s.username.is_empty() {
                        json!({ "urls": s.urls })
                    } else {
                        json!({
                            "urls": s.urls,
                            "username": s.username,
                            "credential": s.credential,
                        })
                    }
                })
                .collect();
            let cfg = hub.load_turn_config();
            let b = json!({
                "iceServers": ice_json,
                "hasCustomTurn": cfg.is_configured(),
            })
            .to_string();
            return write_http(&mut stream, 200, "application/json; charset=utf-8", b.as_bytes());
        }
        "/api/turn-config" => {
            if method == "POST" {
                if let Ok(parsed) = serde_json::from_slice::<TurnConfigFile>(&body_bytes) {
                    let configured = parsed.is_configured();
                    if let Ok(pretty) = serde_json::to_string_pretty(&parsed) {
                        let _ = fs::write(&hub.turn_config_path, pretty);
                    }
                    *hub.cf_turn_cache.lock().unwrap() = None;
                    let b = json!({ "ok": true, "configured": configured }).to_string();
                    return write_http(&mut stream, 200, "application/json; charset=utf-8", b.as_bytes());
                }
                return write_http(&mut stream, 400, "application/json; charset=utf-8", br#"{"ok":false}"#);
            } else {
                let cfg = hub.load_turn_config();
                let b = json!({
                    "provider": cfg.provider,
                    "urls": cfg.urls,
                    "username": cfg.username,
                    "cfKeyId": cfg.cf_key_id,
                    "hasCredential": !cfg.credential.is_empty() || !cfg.cf_api_token.is_empty(),
                    "configured": cfg.is_configured(),
                })
                .to_string();
                return write_http(&mut stream, 200, "application/json; charset=utf-8", b.as_bytes());
            }
        }
        _ => {}
    }

    // Serve her Coquette Minimalist web app (`public/index.html` and assets)!
    let rel_path = if path == "/" || path.starts_with("/sala/") {
        "index.html"
    } else {
        path.trim_start_matches('/')
    };

    if rel_path.contains("..") {
        return write_http(&mut stream, 403, "text/plain", b"Forbidden");
    }

    let mut file_path = hub.public_dir.join(rel_path);
    if !file_path.is_file() {
        file_path = hub.public_dir.join("index.html");
    }

    match fs::read(&file_path) {
        Ok(bytes) => write_http(&mut stream, 200, mime_for(&file_path), &bytes),
        Err(_) => write_http(&mut stream, 404, "text/plain", b"Not Found"),
    }
}

fn handle_viewer_ws(mut reader: WsReader, sender: WsSender, hub: Arc<NativeHub>) {
    let viewer_id = gen_peer_id();
    let _ = sender.send_text(&json!({ "type": "welcome", "peerId": viewer_id }).to_string());

    while let Ok(msg) = reader.next_message(&sender) {
        let WsMessage::Text(txt) = msg else {
            if matches!(msg, WsMessage::Close) {
                break;
            }
            continue;
        };

        let Ok(val) = serde_json::from_str::<Value>(&txt) else {
            continue;
        };
        let msg_type = val.get("type").and_then(|v| v.as_str()).unwrap_or("");

        match msg_type {
            "join" => {
                let name = val
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Convidada")
                    .trim()
                    .chars()
                    .take(28)
                    .collect::<String>();
                let name = if name.is_empty() { "Convidada".into() } else { name };
                let device = val
                    .get("device")
                    .and_then(|v| v.as_str())
                    .unwrap_or("desktop")
                    .to_string();
                let room_id = hub.room_id.lock().unwrap().clone();
                let now_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);

                let new_viewer = ViewerPeer {
                    id: viewer_id.clone(),
                    name: name.clone(),
                    device: device.clone(),
                    joined_at: now_ms,
                    ws: sender.clone(),
                };

                let mut peers_json = Vec::new();
                // Always include the native Rust PC host as the primary room member!
                peers_json.push(json!({
                    "id": HOST_PEER_ID,
                    "name": hub.host_name.lock().unwrap().clone(),
                    "device": "desktop",
                    "isStreaming": hub.host_streaming.load(Ordering::Relaxed),
                    "streamMeta": hub.host_meta.lock().unwrap().clone(),
                    "joinedAt": now_ms.saturating_sub(1000),
                }));

                let mut other_senders = Vec::new();
                {
                    let mut vmap = hub.viewers.lock().unwrap();
                    vmap.insert(viewer_id.clone(), new_viewer);
                    for v in vmap.values() {
                        peers_json.push(json!({
                            "id": v.id,
                            "name": v.name,
                            "device": v.device,
                            "isStreaming": false,
                            "streamMeta": Value::Null,
                            "joinedAt": v.joined_at,
                        }));
                        if v.id != viewer_id {
                            other_senders.push(v.ws.clone());
                        }
                    }
                }

                let state_msg = json!({
                    "type": "room-state",
                    "roomId": room_id,
                    "selfId": viewer_id,
                    "peers": peers_json,
                })
                .to_string();
                let _ = sender.send_text(&state_msg);

                let joined_msg = json!({
                    "type": "peer-joined",
                    "peer": {
                        "id": viewer_id,
                        "name": name,
                        "device": device,
                        "isStreaming": false,
                        "streamMeta": Value::Null,
                        "joinedAt": now_ms,
                    }
                })
                .to_string();
                for s in other_senders {
                    let _ = s.send_text(&joined_msg);
                }
            }

            "watch-request" => {
                // Viewer now initiates its own recvonly Offer via "signal" (so webrtc-rs answers as DTLS Client)
            }

            "watch-stop" => {
                let h = hub.clone();
                let vid = viewer_id.clone();
                hub.rt_handle.spawn(async move {
                    h.close_viewer_session(&vid).await;
                });
            }

            "signal" => {
                if let Some(data) = val.get("data").cloned() {
                    let h = hub.clone();
                    let vid = viewer_id.clone();
                    let ws_c = sender.clone();
                    hub.rt_handle.spawn(async move {
                        h.handle_viewer_signal(vid, data, ws_c).await;
                    });
                }
            }

            "ping" => {
                let ts = val.get("ts").cloned().unwrap_or(Value::Null);
                let _ = sender.send_text(&json!({ "type": "pong", "ts": ts }).to_string());
            }

            _ => {}
        }
    }

    // Viewer disconnected
    let others: Vec<WsSender> = {
        let mut vmap = hub.viewers.lock().unwrap();
        vmap.remove(&viewer_id);
        vmap.values().map(|v| v.ws.clone()).collect()
    };
    let left_msg = json!({ "type": "peer-left", "peerId": viewer_id }).to_string();
    for s in others {
        let _ = s.send_text(&left_msg);
    }

    let h = hub.clone();
    let vid = viewer_id;
    hub.rt_handle.spawn(async move {
        h.close_viewer_session(&vid).await;
    });
    sender.close();
}

fn fetch_cloudflare_ice_servers(key_id: &str, api_token: &str) -> Option<Vec<RTCIceServer>> {
    let url = format!(
        "https://rtc.live.cloudflare.com/v1/turn/keys/{}/credentials/generate-ice-servers",
        key_id.trim()
    );
    let out = Command::new("curl.exe")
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
    if !out.status.success() {
        return None;
    }
    let v: Value = serde_json::from_slice(&out.stdout).ok()?;
    let arr = v.get("iceServers")?.as_array()?;
    let mut result = Vec::new();
    for item in arr {
        let mut urls = Vec::new();
        if let Some(u_str) = item.get("urls").and_then(|u| u.as_str()) {
            urls.push(u_str.to_string());
        } else if let Some(u_arr) = item.get("urls").and_then(|u| u.as_array()) {
            // Put UDP URLs strictly first
            for u in u_arr {
                if let Some(s) = u.as_str() {
                    if s.contains("transport=udp") || s.starts_with("stun:") {
                        urls.push(s.to_string());
                    }
                }
            }
            for u in u_arr {
                if let Some(s) = u.as_str() {
                    if !s.contains("transport=udp") && !s.starts_with("stun:") {
                        urls.push(s.to_string());
                    }
                }
            }
        }
        if !urls.is_empty() {
            let username = item
                .get("username")
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .to_string();
            let credential = item
                .get("credential")
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .to_string();
            let credential_type = if !username.is_empty() && !credential.is_empty() {
                RTCIceCredentialType::Password
            } else {
                RTCIceCredentialType::default()
            };
            result.push(RTCIceServer {
                urls,
                username,
                credential,
                credential_type,
            });
        }
    }
    if result.is_empty() {
        None
    } else {
        Some(result)
    }
}

fn write_http(stream: &mut TcpStream, status: u16, ctype: &str, body: &[u8]) -> std::io::Result<()> {
    let st = match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Error",
    };
    let hdr = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n",
        status,
        st,
        ctype,
        body.len()
    );
    stream.write_all(hdr.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

fn mime_for(p: &Path) -> &'static str {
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
        _ => "application/octet-stream",
    }
}
