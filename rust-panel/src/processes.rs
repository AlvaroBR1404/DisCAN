//! Native Win32 Process Tree & Window Scanner (Zero external crates)
//! - Finds the root PID of Discord's Electron process tree so WASAPI excludes ALL Discord child audio processes.
//! - Lists visible open application/game windows via User32 EnumWindows.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;

const TH32CS_SNAPPROCESS: u32 = 0x00000002;
const INVALID_HANDLE_VALUE: isize = -1;

#[repr(C)]
struct PROCESSENTRY32W {
    dw_size: u32,
    cnt_usage: u32,
    th32_process_id: u32,
    th32_default_heap_id: usize,
    th32_module_id: u32,
    cnt_threads: u32,
    th32_parent_process_id: u32,
    pc_pri_class_base: i32,
    dw_flags: u32,
    sz_exe_file: [u16; 260],
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> isize;
    fn Process32FirstW(h_snapshot: isize, lppe: *mut PROCESSENTRY32W) -> i32;
    fn Process32NextW(h_snapshot: isize, lppe: *mut PROCESSENTRY32W) -> i32;
    fn CloseHandle(h_object: isize) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn EnumWindows(lp_enum_func: extern "system" fn(isize, isize) -> i32, l_param: isize) -> i32;
    fn IsWindowVisible(h_wnd: isize) -> i32;
    fn GetWindowTextLengthW(h_wnd: isize) -> i32;
    fn GetWindowTextW(h_wnd: isize, lp_string: *mut u16, n_max_count: i32) -> i32;
    fn GetWindowThreadProcessId(h_wnd: isize, lpdw_process_id: *mut u32) -> u32;
}

#[derive(Clone, Debug)]
pub struct DiscordInfo {
    pub found: bool,
    pub root_pid: u32,
    pub process_name: String,
}

#[derive(Clone, Debug)]
pub struct AppWindowInfo {
    pub pid: u32,
    pub name: String,
    pub title: String,
}

fn is_discord_name(stem_lower: &str) -> bool {
    matches!(
        stem_lower,
        "discord"
            | "discordptb"
            | "discordcanary"
            | "discorddevelopment"
            | "vesktop"
            | "armcord"
            | "legcord"
    )
}

fn is_ignored_app(stem_lower: &str) -> bool {
    matches!(
        stem_lower,
        "discam-panel"
            | "discam.audioagent"
            | "textinputhost"
            | "applicationframehost"
            | "systemsettings"
            | "shellexperiencehost"
            | "searchhost"
            | "startmenuexperiencehost"
    )
}

fn snapshot_process_tree() -> HashMap<u32, (u32, String)> {
    let mut map = HashMap::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == 0 || snap == INVALID_HANDLE_VALUE {
            return map;
        }

        let mut entry = PROCESSENTRY32W {
            dw_size: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            cnt_usage: 0,
            th32_process_id: 0,
            th32_default_heap_id: 0,
            th32_module_id: 0,
            cnt_threads: 0,
            th32_parent_process_id: 0,
            pc_pri_class_base: 0,
            dw_flags: 0,
            sz_exe_file: [0; 260],
        };

        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let nul_pos = entry
                    .sz_exe_file
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.sz_exe_file.len());
                let exe = String::from_utf16_lossy(&entry.sz_exe_file[..nul_pos]);
                let stem = exe
                    .rsplit(['\\', '/'])
                    .next()
                    .unwrap_or(&exe)
                    .trim_end_matches(".exe")
                    .trim_end_matches(".EXE")
                    .to_string();
                map.insert(entry.th32_process_id, (entry.th32_parent_process_id, stem));

                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }

        CloseHandle(snap);
    }
    map
}

pub fn find_discord_root() -> DiscordInfo {
    let tree = snapshot_process_tree();
    let mut discord_pids = Vec::new();

    for (&pid, (_ppid, name)) in &tree {
        if is_discord_name(&name.to_ascii_lowercase()) {
            discord_pids.push((pid, name.clone()));
        }
    }

    if discord_pids.is_empty() {
        return DiscordInfo {
            found: false,
            root_pid: 0,
            process_name: String::new(),
        };
    }

    let mut root_candidates: HashMap<u32, String> = HashMap::new();
    for (pid, name) in &discord_pids {
        let mut curr = *pid;
        for _ in 0..32 {
            if let Some(&(parent_pid, _)) = tree.get(&curr) {
                if parent_pid != curr && parent_pid != 0 {
                    if let Some((_, parent_name)) = tree.get(&parent_pid) {
                        if is_discord_name(&parent_name.to_ascii_lowercase()) {
                            curr = parent_pid;
                            continue;
                        }
                    }
                }
            }
            break;
        }
        let rname = tree
            .get(&curr)
            .map(|(_, n)| n.clone())
            .unwrap_or_else(|| name.clone());
        root_candidates.insert(curr, rname);
    }

    let mut best_root = 0u32;
    let mut best_name = String::new();
    let mut best_count = -1i32;

    for (&cand_pid, cand_name) in &root_candidates {
        let mut count = 0i32;
        for &(pid, _) in &discord_pids {
            let mut curr = pid;
            for _ in 0..32 {
                if curr == cand_pid {
                    count += 1;
                    break;
                }
                if let Some(&(ppid, _)) = tree.get(&curr) {
                    if ppid == 0 || ppid == curr {
                        break;
                    }
                    curr = ppid;
                } else {
                    break;
                }
            }
        }
        if count > best_count {
            best_count = count;
            best_root = cand_pid;
            best_name = cand_name.clone();
        }
    }

    DiscordInfo {
        found: best_root > 0,
        root_pid: best_root,
        process_name: if best_root > 0 {
            format!("{}.exe", best_name)
        } else {
            String::new()
        },
    }
}

extern "system" fn enum_windows_proc(hwnd: isize, lparam: isize) -> i32 {
    unsafe {
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return 1;
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let copied = GetWindowTextW(hwnd, buf.as_mut_ptr(), len + 1);
        if copied <= 0 {
            return 1;
        }
        let title = String::from_utf16_lossy(&buf[..copied as usize]).trim().to_string();
        if title.is_empty() || title == "Program Manager" {
            return 1;
        }

        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid != 0 {
            let list = &mut *(lparam as *mut Vec<(u32, String)>);
            list.push((pid, title));
        }
    }
    1
}

pub fn list_open_apps() -> Vec<AppWindowInfo> {
    let tree = snapshot_process_tree();
    let mut raw_windows: Vec<(u32, String)> = Vec::new();
    unsafe {
        let ptr = &mut raw_windows as *mut Vec<(u32, String)> as *mut c_void as isize;
        EnumWindows(enum_windows_proc, ptr);
    }

    let self_pid = std::process::id();
    let mut seen_roots = HashSet::new();
    let mut result = Vec::new();

    for (pid, mut title) in raw_windows {
        if pid == self_pid {
            continue;
        }
        let Some((_, name)) = tree.get(&pid) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if is_ignored_app(&lower) {
            continue;
        }

        // Walk up within the same executable name to find the root PID
        let mut root_pid = pid;
        for _ in 0..16 {
            if let Some(&(ppid, _)) = tree.get(&root_pid) {
                if ppid != 0 && ppid != root_pid {
                    if let Some((_, pname)) = tree.get(&ppid) {
                        if pname.eq_ignore_ascii_case(name) {
                            root_pid = ppid;
                            continue;
                        }
                    }
                }
            }
            break;
        }

        if seen_roots.insert(root_pid) {
            if title.chars().count() > 48 {
                title = title.chars().take(45).collect::<String>() + "...";
            }
            result.push(AppWindowInfo {
                pid: root_pid,
                name: name.clone(),
                title,
            });
        }
    }

    result.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    result
}
