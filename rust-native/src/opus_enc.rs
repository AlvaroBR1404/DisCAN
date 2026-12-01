//! Real-Time 48 kHz Stereo Opus Encoder (20ms packets = 960 stereo frames)
//! Feeds WebRTC TrackLocalStaticSample directly with zero intermediate IPC/WebSockets.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use audiopus::coder::Encoder as OpusEncoder;
use audiopus::{Application, Bitrate, Channels, SampleRate};
use bytes::Bytes;

use crate::processes::{find_discord_root, DiscordInfo};
use crate::rtc_server::NativeHub;
use crate::wasapi::{LoopbackMode, WasapiCapture};

const OPUS_FRAME_SAMPLES_STEREO: usize = 960 * 2; // 20ms @ 48 kHz stereo

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NativeAudioMode {
    ExcludeDiscord,
    IncludeWindowPid(u32),
    FullSystem,
    Muted,
}

pub struct NativeAudioPipeline {
    capture: WasapiCapture,
    pub mode: NativeAudioMode,
    pub muted: Arc<AtomicBool>,
    pub level_pct: Arc<AtomicU32>,
    pub last_discord: DiscordInfo,
    hub: Arc<NativeHub>,
}

impl NativeAudioPipeline {
    pub fn new(hub: Arc<NativeHub>) -> Self {
        Self {
            capture: WasapiCapture::new(),
            mode: NativeAudioMode::ExcludeDiscord,
            muted: Arc::new(AtomicBool::new(false)),
            level_pct: Arc::new(AtomicU32::new(0)),
            last_discord: find_discord_root(),
            hub,
        }
    }

    pub fn start(&mut self, mode: NativeAudioMode) -> Result<(), String> {
        self.mode = mode;
        self.last_discord = find_discord_root();

        if mode == NativeAudioMode::Muted {
            self.stop();
            return Ok(());
        }

        let (target_pid, lb_mode) = match mode {
            NativeAudioMode::IncludeWindowPid(pid) if pid > 0 => (pid, LoopbackMode::IncludeProcessTree),
            NativeAudioMode::IncludeWindowPid(_) => (std::process::id(), LoopbackMode::ExcludeProcessTree),
            NativeAudioMode::FullSystem => (std::process::id(), LoopbackMode::ExcludeProcessTree),
            NativeAudioMode::ExcludeDiscord => {
                if self.last_discord.found {
                    (self.last_discord.root_pid, LoopbackMode::ExcludeProcessTree)
                } else {
                    (std::process::id(), LoopbackMode::ExcludeProcessTree)
                }
            }
            NativeAudioMode::Muted => unreachable!(),
        };

        let mut encoder = OpusEncoder::new(SampleRate::Hz48000, Channels::Stereo, Application::Audio)
            .map_err(|e| format!("Erro iniciando Opus encoder: {:?}", e))?;
        let _ = encoder.set_bitrate(Bitrate::BitsPerSecond(128_000));
        let _ = encoder.set_inband_fec(true);

        let mut accum: Vec<i16> = Vec::with_capacity(OPUS_FRAME_SAMPLES_STEREO * 2);
        let mut opus_out = [0u8; 1500];

        let muted_flag = self.muted.clone();
        let level_atom = self.level_pct.clone();
        let hub_clone = self.hub.clone();

        self.capture.start(target_pid, lb_mode, move |samples| {
            let is_muted = muted_flag.load(Ordering::Relaxed);

            // Compute live peak level for UI bar
            let mut max_abs: i32 = 0;
            if !is_muted {
                for &s in samples.iter().step_by(4) {
                    let a = (s as i32).abs();
                    if a > max_abs {
                        max_abs = a;
                    }
                }
            }
            let pct = (((max_abs as f32 / 32768.0).sqrt() * 125.0) as u32).min(100);
            level_atom.store(pct, Ordering::Relaxed);

            if is_muted {
                accum.extend(std::iter::repeat_n(0i16, samples.len()));
            } else {
                accum.extend_from_slice(samples);
            }

            while accum.len() >= OPUS_FRAME_SAMPLES_STEREO {
                let frame = &accum[..OPUS_FRAME_SAMPLES_STEREO];
                if let Ok(len) = encoder.encode(frame, &mut opus_out) {
                    if len > 0 {
                        let packet = Bytes::copy_from_slice(&opus_out[..len]);
                        hub_clone
                            .rt_handle
                            .block_on(hub_clone.broadcast_audio_sample(packet, Duration::from_millis(20)));
                    }
                }
                accum.drain(..OPUS_FRAME_SAMPLES_STEREO);
            }
        })
    }

    pub fn check_discord_hot_reload(&mut self) {
        if self.mode != NativeAudioMode::ExcludeDiscord || !self.capture.is_running.load(Ordering::Relaxed) {
            return;
        }
        let current = find_discord_root();
        if current.found != self.last_discord.found || current.root_pid != self.last_discord.root_pid {
            let _ = self.start(NativeAudioMode::ExcludeDiscord);
        }
    }

    pub fn stop(&mut self) {
        self.capture.stop();
        self.level_pct.store(0, Ordering::Relaxed);
    }
}
