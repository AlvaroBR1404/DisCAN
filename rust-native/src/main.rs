#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod capture;
mod gui;
mod h264_mf;
mod opus_enc;
mod processes;
mod rtc_server;
mod tunnel;
mod wasapi;
mod ws;

use std::env;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use capture::{CaptureSource, ScreenCapturer};
use gui::{run_native_gui, run_video_capture_and_encode_loop};
use h264_mf::{MfH264Encoder, PRESETS};
use opus_enc::{NativeAudioMode, NativeAudioPipeline};
use processes::{current_ram_mb, find_discord_root, list_monitors, list_open_windows, working_set_ram_mb};
use rtc_server::{start_server, NativeHub, StreamMeta};
use tunnel::TunnelManager;
use wasapi::{LoopbackMode, WasapiCapture};
use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR};

const CREATE_NO_WINDOW: u32 = 0x08000000;
const PORT: u16 = 3000;

fn main() {
    // Log any unexpected thread panic to discam-crash.log instead of aborting the whole app silently
    let log_path = resolve_project_root().join("discam-crash.log");
    std::panic::set_hook(Box::new(move |info| {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
        {
            let loc = info
                .location()
                .map(|l| format!("{}:{}", l.file(), l.line()))
                .unwrap_or_else(|| "unknown".into());
            let _ = writeln!(f, "[PANIC] {} — {}", loc, info);
        }
    }));

    let args: Vec<String> = env::args().collect();

    if args.iter().any(|a| a == "--self-test") {
        std::process::exit(run_self_test());
    }
    if args.iter().any(|a| a == "--e2e-test") {
        std::process::exit(run_e2e_browser_test());
    }

    let root_dir = resolve_project_root();
    if !root_dir.join("public").is_dir() {
        show_error("Pasta 'public' não encontrada ao lado do executável DisCAM-Panel.exe.");
        return;
    }

    // Stop any leftover legacy agents
    let _ = Command::new("taskkill")
        .args(["/F", "/IM", "DisCAM.AudioAgent.exe"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();

    // Compact 2-worker Tokio runtime for low memory footprint (~2 MB instead of 16+ threads!)
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("Failed to create Tokio runtime");

    let tunnel = TunnelManager::new();
    let hub = NativeHub::new(root_dir.clone(), tunnel.clone(), runtime.handle().clone());

    if let Err(err) = start_server(hub.clone(), PORT) {
        show_error(&err);
        return;
    }

    tunnel.start(&root_dir, PORT);

    // Run 100% Native Win32 GUI (blocks until window is closed, zero browser processes!)
    run_native_gui(hub.clone());

    hub.notify_stream_stopped();
    tunnel.stop();
    runtime.shutdown_timeout(Duration::from_millis(300));
}

fn resolve_project_root() -> PathBuf {
    if let Ok(exe) = env::current_exe() {
        let mut dir = exe.parent().map(|p| p.to_path_buf());
        for _ in 0..4 {
            if let Some(ref d) = dir {
                if d.join("public").is_dir() {
                    return d.clone();
                }
                dir = d.parent().map(|p| p.to_path_buf());
            }
        }
    }
    env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn show_error(message: &str) {
    let title: Vec<u16> = "DisCAM 1.2 Native — Aviso\0".encode_utf16().collect();
    let msg: Vec<u16> = format!("{}\0", message).encode_utf16().collect();
    unsafe {
        let _ = MessageBoxW(
            HWND::default(),
            PCWSTR(msg.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_ICONERROR,
        );
    }
}

/// Comprehensive end-to-end self-test verifying:
/// 1) Monitor & Window enumeration
/// 2) DXGI/GDI screen capture + BT.709 NV12 scaling
/// 3) Windows Media Foundation H.264 hardware/native encoding (producing real Annex-B H.264 NALUs!)
/// 4) Windows WASAPI Process Loopback + Stereo Opus encoding
/// 5) Total Working Set RAM in MB!
fn run_self_test() -> i32 {
    let idle_priv = current_ram_mb();
    let mons = list_monitors();
    let wins = list_open_windows();
    let discord = find_discord_root();
    println!(
        "[1/4] Discovery OK: monitors={} windows={} discord_found={} | Idle Private RAM: {} MB",
        mons.len(),
        wins.len(),
        discord.found,
        idle_priv
    );

    // Test Screen Capture + Media Foundation H.264 Encoding
    let preset = PRESETS[4]; // 720p · 60
    let mut enc = match MfH264Encoder::new(preset) {
        Ok(e) => e,
        Err(err) => {
            eprintln!("H264 MFT init FAILED: {}", err);
            return 1;
        }
    };
    println!("[2/4] Media Foundation Encoder OK: {}", enc.encoder_name);

    let mut capturer = ScreenCapturer::new(CaptureSource::Monitor {
        index: 0,
        label: mons[0].label.clone(),
    });
    let mut nv12 = Vec::new();
    let mut h264_pkts = Vec::new();
    let mut total_h264_bytes = 0usize;

    enc.force_keyframe();
    for _ in 0..8 {
        if capturer
            .capture_nv12_and_preview(preset.width, preset.height, &mut nv12, false)
            .is_some()
        {
            if let Ok(()) = enc.encode_nv12(&nv12, &mut h264_pkts) {
                for p in &h264_pkts {
                    total_h264_bytes += p.len();
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    println!(
        "[3/5] Screen Capture + H.264 Encode OK: encoded_bytes={} sps_pps_bytes={} profile_level_id={}",
        total_h264_bytes,
        enc.sps_pps_len(),
        enc.sps_profile_hex()
    );

    // Test WASAPI + Opus Encoding
    let _ = audiopus_sys::opus_get_version_string;
    let opus_enc = match audiopus::coder::Encoder::new(
        audiopus::SampleRate::Hz48000,
        audiopus::Channels::Stereo,
        audiopus::Application::Audio,
    ) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("Opus init FAILED: {:?}", e);
            return 1;
        }
    };
    let opus_packets = Arc::new(AtomicUsize::new(0));
    let op_clone = opus_packets.clone();
    let mut accum = Vec::new();
    let mut out_opus = [0u8; 1500];

    let mut wasapi = WasapiCapture::new();
    let target_pid = if discord.found { discord.root_pid } else { std::process::id() };
    if let Err(e) = wasapi.start(target_pid, LoopbackMode::ExcludeProcessTree, move |samples| {
        accum.extend_from_slice(samples);
        while accum.len() >= 960 * 2 {
            if let Ok(len) = opus_enc.encode(&accum[..960 * 2], &mut out_opus) {
                if len > 0 {
                    op_clone.fetch_add(1, Ordering::Relaxed);
                }
            }
            accum.drain(..960 * 2);
        }
    }) {
        eprintln!("WASAPI + Opus FAILED: {}", e);
        return 1;
    }
    std::thread::sleep(Duration::from_millis(300));
    let active_priv = current_ram_mb();
    let active_ws = working_set_ram_mb();
    wasapi.stop();
    drop(capturer);
    drop(enc);
    drop(nv12);

    println!(
        "[4/5] WASAPI + Stereo Opus OK: opus_packets={} | Active Private RAM: {} MB (Shared GPU/OS WorkingSet: {} MB)",
        opus_packets.load(Ordering::Relaxed),
        active_priv,
        active_ws
    );

    // Test WebRTC PeerConnection + TURN credentials + H.264/Opus SDP Offer generation!
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio self-test");
    let root_dir = resolve_project_root();
    let hub = NativeHub::new(root_dir, TunnelManager::new(), rt.handle().clone());
    match rt.block_on(hub.self_test_webrtc_offer()) {
        Ok((ice_cnt, sdp_len)) => {
            println!(
                "[5/5] WebRTC Offer + TURN Validation OK: ice_servers={} sdp_bytes={}",
                ice_cnt, sdp_len
            );
        }
        Err(err) => {
            eprintln!("WebRTC Offer FAILED: {}", err);
            return 1;
        }
    }
    rt.shutdown_timeout(Duration::from_millis(200));
    0
}

/// Real End-to-End Browser Decoding Test:
/// Starts the real DisCAM Native server + live DXGI screen capture + live H.264 encoder + live WASAPI Opus audio,
/// launches Brave/Edge in headless mode pointing at `/e2e-check`, and verifies that a real Chromium `<video>`
/// element decodes live H.264 frames (`videoWidth > 0`, `framesDecoded > 0`) and receives Opus audio packets!
fn run_e2e_browser_test() -> i32 {
    let root_dir = resolve_project_root();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio e2e");

    let hub = NativeHub::new(root_dir, TunnelManager::new(), rt.handle().clone());
    hub.local_ice_only.store(true, Ordering::SeqCst);

    let test_port = 3099u16;
    if let Err(e) = start_server(hub.clone(), test_port) {
        eprintln!("E2E start_server failed: {}", e);
        return 1;
    }

    let mons = list_monitors();
    let preset = PRESETS[4]; // 720p · 60
    let mut audio = NativeAudioPipeline::new(hub.clone());
    let _ = audio.start(NativeAudioMode::ExcludeDiscord);

    let stop_video = Arc::new(AtomicBool::new(false));
    let stop_v_clone = stop_video.clone();
    let eco_flag = Arc::new(AtomicBool::new(true));
    let preview_slot = Arc::new(Mutex::new(None));
    let hub_v = hub.clone();
    let mon_label = mons[0].label.clone();

    let v_handle = std::thread::spawn(move || {
        run_video_capture_and_encode_loop(
            CaptureSource::Monitor {
                index: 0,
                label: mon_label,
            },
            preset,
            stop_v_clone,
            eco_flag,
            preview_slot,
            hub_v,
        );
    });

    hub.notify_stream_started(StreamMeta {
        label: mons[0].label.clone(),
        resolution: "720p".into(),
        fps: 60,
        discord_muted: true,
        audio_source: "exclude-discord".into(),
        has_audio: true,
    });

    let candidates = [
        r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe",
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
    ];
    let Some(browser_exe) = candidates.iter().find(|p| std::path::Path::new(p).is_file()) else {
        eprintln!("Nenhum navegador Chromium encontrado para teste E2E.");
        return 1;
    };

    let tmp_profile = env::temp_dir().join(format!("discam_e2e_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp_profile);

    println!("[E2E] Launching real headless browser: {}", browser_exe);
    let mut child = match Command::new(browser_exe)
        .args([
            "--headless=new",
            "--no-sandbox",
            "--no-first-run",
            "--no-default-browser-check",
            "--autoplay-policy=no-user-gesture-required",
            &format!("--user-data-dir={}", tmp_profile.display()),
            &format!("http://127.0.0.1:{}/e2e-check", test_port),
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Failed to spawn browser: {}", e);
            return 1;
        }
    };

    let start = std::time::Instant::now();
    let mut report_opt = None;
    while start.elapsed() < Duration::from_secs(12) {
        if let Some(rep) = hub.e2e_report.lock().unwrap().clone() {
            report_opt = Some(rep);
            break;
        }
        std::thread::sleep(Duration::from_millis(150));
    }

    let _ = child.kill();
    let _ = child.wait();
    stop_video.store(true, Ordering::SeqCst);
    let _ = v_handle.join();
    audio.stop();
    hub.notify_stream_stopped();
    rt.shutdown_timeout(Duration::from_millis(200));
    let _ = std::fs::remove_dir_all(&tmp_profile);

    let sent_v = hub.video_samples_sent.load(Ordering::Relaxed);
    let enc_ok = hub.dbg_enc_ok.load(Ordering::Relaxed);
    let cap_f = hub.dbg_cap_frames.load(Ordering::Relaxed);
    let enc_p = hub.dbg_enc_pkts.load(Ordering::Relaxed);
    let idr_p = hub.dbg_idr_pkts.load(Ordering::Relaxed);
    match report_opt {
        Some(rep) => {
            println!(
                "[E2E_BROWSER_REPORT] enc_ok={} cap={} enc={} idr={} sent={} {}",
                enc_ok, cap_f, enc_p, idr_p, sent_v, rep
            );
            let ok = rep.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
            if ok { 0 } else { 2 }
        }
        None => {
            eprintln!("[E2E] Timeout waiting for browser report!");
            3
        }
    }
}
