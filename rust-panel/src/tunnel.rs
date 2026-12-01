//! Background Cloudflare Quick Tunnel Manager (Zero CMD Windows!)
//! Spawns cloudflared.exe with CREATE_NO_WINDOW and captures the live https://*.trycloudflare.com URL.

use std::io::{BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

const CREATE_NO_WINDOW: u32 = 0x08000000;

pub struct TunnelManager {
    pub public_url: Arc<Mutex<String>>,
    pub status: Arc<Mutex<String>>,
    child: Mutex<Option<Child>>,
}

impl TunnelManager {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            public_url: Arc::new(Mutex::new(String::new())),
            status: Arc::new(Mutex::new("starting".into())),
            child: Mutex::new(None),
        })
    }

    pub fn start(self: &Arc<Self>, root_dir: &Path, local_port: u16) {
        let Some(cf_bin) = find_cloudflared(root_dir) else {
            *self.status.lock().unwrap() = "missing".into();
            return;
        };

        let cmd_res = Command::new(&cf_bin)
            .args(["tunnel", "--url", &format!("http://localhost:{}", local_port)])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();

        let mut child = match cmd_res {
            Ok(c) => c,
            Err(_) => {
                *self.status.lock().unwrap() = "error".into();
                return;
            }
        };

        if let Some(stderr) = child.stderr.take() {
            let url_ref = self.public_url.clone();
            let st_ref = self.status.clone();
            thread::spawn(move || {
                let reader = BufReader::new(stderr);
                for line in reader.lines().map_while(Result::ok) {
                    if let Some(found) = extract_trycloudflare_url(&line) {
                        *url_ref.lock().unwrap() = found;
                        *st_ref.lock().unwrap() = "ready".into();
                    }
                }
            });
        }

        *self.child.lock().unwrap() = Some(child);
    }

    pub fn stop(&self) {
        if let Ok(mut guard) = self.child.lock() {
            if let Some(mut c) = guard.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }
}

impl Drop for TunnelManager {
    fn drop(&mut self) {
        self.stop();
    }
}

fn find_cloudflared(root_dir: &Path) -> Option<PathBuf> {
    let local = root_dir.join("cloudflared.exe");
    if local.is_file() {
        return Some(local);
    }

    if let Ok(pf) = std::env::var("ProgramFiles") {
        let p = PathBuf::from(pf).join("cloudflared").join("cloudflared.exe");
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(pf86) = std::env::var("ProgramFiles(x86)") {
        let p = PathBuf::from(pf86).join("cloudflared").join("cloudflared.exe");
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(la) = std::env::var("LOCALAPPDATA") {
        let p = PathBuf::from(la)
            .join("Microsoft")
            .join("WinGet")
            .join("Links")
            .join("cloudflared.exe");
        if p.is_file() {
            return Some(p);
        }
    }

    None
}

fn extract_trycloudflare_url(line: &str) -> Option<String> {
    let start = line.find("https://")?;
    let slice = &line[start..];
    let end = slice
        .find(|c: char| c.is_whitespace() || c == '|' || c == '"' || c == '\'')
        .unwrap_or(slice.len());
    let candidate = &slice[..end];
    if candidate.contains(".trycloudflare.com") && !candidate.contains("api.") {
        Some(candidate.trim_end_matches('/').to_string())
    } else {
        None
    }
}
