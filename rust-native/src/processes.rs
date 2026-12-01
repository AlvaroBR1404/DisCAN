//! Native Win32 Monitor, Window & Discord Process Tree Discovery + RAM Telemetry.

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

#[repr(C)]
#[derive(Clone, Copy)]
struct RECT {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct PROCESS_MEMORY_COUNTERS_EX {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_usage: usize,
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> isize;
    fn Process32FirstW(h_snapshot: isize, lppe: *mut PROCESSENTRY32W) -> i32;
    fn Process32NextW(h_snapshot: isize, lppe: *mut PROCESSENTRY32W) -> i32;
    fn CloseHandle(h_object: isize) -> i32;
    fn GetCurrentProcess() -> isize;
    fn K32GetProcessMemoryInfo(process: isize, ppsmem_counters: *mut PROCESS_MEMORY_COUNTERS_EX, cb: u32) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn EnumWindows(lp_enum_func: extern "system" fn(isize, isize) -> i32, l_param: isize) -> i32;
    fn IsWindowVisible(h_wnd: isize) -> i32;
    fn IsIconic(h_wnd: isize) -> i32;
    fn GetWindowTextLengthW(h_wnd: isize) -> i32;
    fn GetWindowTextW(h_wnd: isize, lp_string: *mut u16, n_max_count: i32) -> i32;
    fn GetWindowThreadProcessId(h_wnd: isize, lpdw_process_id: *mut u32) -> u32;
    fn GetWindowRect(h_wnd: isize, lp_rect: *mut RECT) -> i32;
    fn EnumDisplayMonitors(
        hdc: isize,
        lprc_clip: *const RECT,
        lpfn_enum: extern "system" fn(isize, isize, *mut RECT, isize) -> i32,
        dw_data: isize,
    ) -> i32;
}

#[derive(Clone, Debug)]
pub struct DiscordInfo {
    pub found: bool,
    pub root_pid: u32,
    #[allow(dead_code)]
    pub process_name: String,
}

#[derive(Clone, Debug)]
pub struct MonitorSource {
    pub index: usize,
    pub label: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug)]
pub struct WindowSource {
    pub hwnd: isize,
    pub root_pid: u32,
    pub name: String,
    pub title: String,
}

/// Returns current process Private RAM in megabytes (excluding shared OS/GPU driver DLLs, matching Task Manager).
pub fn current_ram_mb() -> u32 {
    unsafe {
        let mut pmc = std::mem::zeroed::<PROCESS_MEMORY_COUNTERS_EX>();
        pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) != 0 {
            let priv_bytes = if pmc.private_usage > 0 {
                pmc.private_usage.min(pmc.working_set_size)
            } else {
                pmc.working_set_size
            };
            ((priv_bytes as u64) / (1024 * 1024)) as u32
        } else {
            0
        }
    }
}

/// Returns total Working Set (including shared Windows & GPU driver DLL pages) in megabytes.
pub fn working_set_ram_mb() -> u32 {
    unsafe {
        let mut pmc = std::mem::zeroed::<PROCESS_MEMORY_COUNTERS_EX>();
        pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) != 0 {
            ((pmc.working_set_size as u64) / (1024 * 1024)) as u32
        } else {
            0
        }
    }
}

extern "system" fn enum_monitors_proc(_hmon: isize, _hdc: isize, lprc: *mut RECT, lparam: isize) -> i32 {
    unsafe {
        if !lprc.is_null() {
            let r = *lprc;
            let w = (r.right - r.left).max(0) as u32;
            let h = (r.bottom - r.top).max(0) as u32;
            if w > 0 && h > 0 {
                let list = &mut *(lparam as *mut Vec<MonitorSource>);
                let idx = list.len();
                list.push(MonitorSource {
                    index: idx,
                    label: format!("Monitor {} ({}×{})", idx + 1, w, h),
                    x: r.left,
                    y: r.top,
                    width: w,
                    height: h,
                });
            }
        }
    }
    1
}

pub fn list_monitors() -> Vec<MonitorSource> {
    let mut monitors: Vec<MonitorSource> = Vec::new();
    unsafe {
        let ptr = &mut monitors as *mut Vec<MonitorSource> as *mut c_void as isize;
        EnumDisplayMonitors(0, std::ptr::null(), enum_monitors_proc, ptr);
    }
    if monitors.is_empty() {
        monitors.push(MonitorSource {
            index: 0,
            label: "Monitor Principal (1920×1080)".into(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        });
    }
    monitors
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
        "discam-native"
            | "discam-panel"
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
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
            return 1;
        }
        let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        if GetWindowRect(hwnd, &mut r) == 0 || (r.right - r.left) < 120 || (r.bottom - r.top) < 90 {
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
            let list = &mut *(lparam as *mut Vec<(isize, u32, String)>);
            list.push((hwnd, pid, title));
        }
    }
    1
}

pub fn list_open_windows() -> Vec<WindowSource> {
    let tree = snapshot_process_tree();
    let mut raw: Vec<(isize, u32, String)> = Vec::new();
    unsafe {
        let ptr = &mut raw as *mut Vec<(isize, u32, String)> as *mut c_void as isize;
        EnumWindows(enum_windows_proc, ptr);
    }

    let self_pid = std::process::id();
    let mut seen_hwnd = HashSet::new();
    let mut result = Vec::new();

    for (hwnd, pid, mut title) in raw {
        if pid == self_pid || !seen_hwnd.insert(hwnd) {
            continue;
        }
        let Some((_, name)) = tree.get(&pid) else {
            continue;
        };
        if is_ignored_app(&name.to_ascii_lowercase()) {
            continue;
        }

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

        if title.chars().count() > 42 {
            title = title.chars().take(39).collect::<String>() + "...";
        }
        result.push(WindowSource {
            hwnd,
            root_pid,
            name: name.clone(),
            title,
        });
    }

    result.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    result
}
