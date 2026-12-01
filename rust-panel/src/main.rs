#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod json_util;
mod processes;
mod server;
mod tunnel;
mod wasapi;
mod ws;

use std::env;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::ptr::null;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use processes::{find_discord_root, list_open_apps};
use server::{start_audio_compat_server, start_http_and_ws_server, AudioHub, ServerContext};
use tunnel::TunnelManager;
use wasapi::{LoopbackMode, WasapiCapture};

const CREATE_NO_WINDOW: u32 = 0x08000000;
const PORT: u16 = 3000;
const AUDIO_COMPAT_PORT: u16 = 47821;

#[link(name = "user32")]
extern "system" {
    fn MessageBoxW(h_wnd: isize, lp_text: *const u16, lp_caption: *const u16, u_type: u32) -> i32;
}

fn show_message_box(title: &str, message: &str, flags: u32) {
    let title_w: Vec<u16> = format!("{}\0", title).encode_utf16().collect();
    let msg_w: Vec<u16> = format!("{}\0", message).encode_utf16().collect();
    unsafe {
        let _ = MessageBoxW(0, msg_w.as_ptr(), title_w.as_ptr(), flags);
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();

    if args.iter().any(|a| a == "--self-test") {
        std::process::exit(run_self_test());
    }

    let root_dir = resolve_project_root();
    if !root_dir.join("public").is_dir() {
        show_message_box(
            "DisCAM 1.1 — Erro",
            "Pasta 'public' não encontrada ao lado do executável DisCAM-Panel.exe.",
            0x10,
        );
        return;
    }

    // Stop any old v1.0 C# audio agent or leftover Node server if user wants pure Rust mode
    let _ = Command::new("taskkill")
        .args(["/F", "/IM", "DisCAM.AudioAgent.exe"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();

    let audio_hub = AudioHub::new();
    let tunnel = TunnelManager::new();
    let ctx = ServerContext::new(root_dir.clone(), audio_hub, tunnel.clone());

    start_audio_compat_server(ctx.clone(), AUDIO_COMPAT_PORT);

    // If port 3000 is free, our Rust engine runs the entire HTTP + WebRTC signaling server AND Cloudflare tunnel!
    // If port 3000 is already running (e.g. user left start-discam.bat open), we still launch the panel cleanly against it!
    let rust_owns_server = start_http_and_ws_server(ctx.clone(), PORT).is_ok();
    if rust_owns_server {
        tunnel.start(&root_dir, PORT);
    }

    let panel_url = format!("http://127.0.0.1:{}/panel", PORT);
    if let Some(mut ui_child) = launch_isolated_app_window(&root_dir, &panel_url) {
        // Block until the user closes the DisCAM Panel window, then shut everything down cleanly!
        let _ = ui_child.wait();
    } else {
        // Fallback: open in default browser and wait if we own the server
        let _ = Command::new("cmd")
            .args(["/c", "start", "", &panel_url])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
        if rust_owns_server {
            show_message_box(
                "DisCAM 1.1 (Motor Rust Ativo)",
                "Painel aberto no navegador padrão.\nClique em OK quando quiser encerrar o servidor e o túnel.",
                0x40,
            );
        }
    }

    ctx.audio_hub.stop_capture();
    tunnel.stop();
    let _ = null::<u8>();
}

fn resolve_project_root() -> PathBuf {
    if let Ok(exe) = env::current_exe() {
        let mut dir = exe.parent().map(|p| p.to_path_buf());
        // Walk up up to 4 levels so running from root OR rust-panel/target/release/ both find `public/`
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

fn launch_isolated_app_window(root_dir: &Path, url: &str) -> Option<Child> {
    let browser = find_chromium_app_host()?;
    let profile_dir = root_dir.join(".panel-runtime");
    let _ = std::fs::create_dir_all(&profile_dir);

    Command::new(browser)
        .args([
            &format!("--app={}", url),
            &format!("--user-data-dir={}", profile_dir.display()),
            "--window-size=1280,760",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-extensions",
            "--disable-sync",
            "--disable-background-networking",
            "--disable-component-update",
            "--disable-features=Translate,msEdgeSidebarV2",
        ])
        .spawn()
        .ok()
}

fn find_chromium_app_host() -> Option<PathBuf> {
    let candidates = [
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe",
    ];
    for c in candidates {
        let p = PathBuf::from(c);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn run_self_test() -> i32 {
    let discord = find_discord_root();
    let apps = list_open_apps();
    println!(
        "Rust ProcessDiscovery: discord_found={} name={} pid={} open_windows={}",
        discord.found,
        discord.process_name,
        discord.root_pid,
        apps.len()
    );

    let target_pid = if discord.found {
        discord.root_pid
    } else {
        std::process::id()
    };

    let packets = Arc::new(AtomicUsize::new(0));
    let bytes = Arc::new(AtomicUsize::new(0));
    let p_clone = packets.clone();
    let b_clone = bytes.clone();

    let mut cap = WasapiCapture::new();
    if let Err(e) = cap.start(target_pid, LoopbackMode::ExcludeProcessTree, move |pcm| {
        p_clone.fetch_add(1, Ordering::Relaxed);
        b_clone.fetch_add(pcm.len(), Ordering::Relaxed);
    }) {
        eprintln!("Rust WASAPI self-test FAILED: {}", e);
        return 1;
    }

    thread::sleep(Duration::from_millis(350));
    cap.stop();

    println!(
        "Rust WASAPI Process Loopback self-test OK! target_pid={} packets={} bytes={}",
        target_pid,
        packets.load(Ordering::Relaxed),
        bytes.load(Ordering::Relaxed)
    );
    0
}
