//! 100% Native Win32 Discord-Dark Full-Screen Window + Floating Translucent HUD (Zero Browser!)
//! Uses a single 32-bit ARGB DIBSection backbuffer + ClearType Segoe UI fonts (~4-8 MB UI RAM).

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use bytes::Bytes;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject,
    DrawTextW, EndPaint, InvalidateRect, SelectObject, SetBkMode, SetTextColor, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, CLEARTYPE_QUALITY, DEFAULT_CHARSET, DIB_RGB_COLORS, DT_CENTER,
    DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FW_BOLD, FW_SEMIBOLD,
    HBITMAP, HDC, HFONT, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetClientRect, GetCursorPos, GetMessageW, LoadCursorW, LoadIconW,
    PostQuitMessage, RegisterClassExW, SetCursor, SetForegroundWindow, SetTimer, ShowWindow,
    TrackPopupMenu, TranslateMessage, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, HICON, IDC_ARROW,
    IDC_HAND, IDI_APPLICATION, MF_STRING, MSG, SW_HIDE, SW_RESTORE, SW_SHOW, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, TPM_RETURNCMD, WINDOW_EX_STYLE, WM_DESTROY, WM_ERASEBKGND, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR, WM_SIZE,
    WM_TIMER, WNDCLASSEXW, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};

const WM_TRAYICON: u32 = 0x8001; // WM_APP + 1
const SIZE_MINIMIZED: usize = 1;
const TRAY_ICON_ID: u32 = 1;
const NIM_ADD: u32 = 0x00000000;
const NIM_DELETE: u32 = 0x00000002;
const NIF_MESSAGE: u32 = 0x00000001;
const NIF_ICON: u32 = 0x00000002;
const NIF_TIP: u32 = 0x00000004;

#[repr(C)]
struct NotifyIconDataW {
    cb_size: u32,
    hwnd: isize,
    uid: u32,
    u_flags: u32,
    u_callback_message: u32,
    h_icon: isize,
    sz_tip: [u16; 128],
}

#[link(name = "shell32")]
extern "system" {
    fn Shell_NotifyIconW(dw_message: u32, lp_data: *const NotifyIconDataW) -> i32;
}

unsafe fn tray_add(hwnd: HWND) {
    let icon = LoadIconW(None, IDI_APPLICATION).unwrap_or(HICON(null_mut()));
    let mut tip = [0u16; 128];
    for (i, ch) in "DisCAM 1.2 — Transmitindo (clique para abrir)".encode_utf16().take(127).enumerate() {
        tip[i] = ch;
    }
    let nid = NotifyIconDataW {
        cb_size: std::mem::size_of::<NotifyIconDataW>() as u32,
        hwnd: hwnd.0 as isize,
        uid: TRAY_ICON_ID,
        u_flags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        u_callback_message: WM_TRAYICON,
        h_icon: icon.0 as isize,
        sz_tip: tip,
    };
    let _ = Shell_NotifyIconW(NIM_ADD, &nid);
}

unsafe fn tray_remove(hwnd: HWND) {
    let nid = NotifyIconDataW {
        cb_size: std::mem::size_of::<NotifyIconDataW>() as u32,
        hwnd: hwnd.0 as isize,
        uid: TRAY_ICON_ID,
        u_flags: 0,
        u_callback_message: 0,
        h_icon: 0,
        sz_tip: [0u16; 128],
    };
    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
}

use crate::capture::{CaptureSource, PreviewFrame, ScreenCapturer};
use crate::h264_mf::{is_idr_packet, MfH264Encoder, VideoPreset, PRESETS};
use crate::opus_enc::{NativeAudioMode, NativeAudioPipeline};
use crate::processes::{current_ram_mb, list_monitors, list_open_windows, MonitorSource, WindowSource};
use crate::rtc_server::{NativeHub, StreamMeta};

const TIMER_UI_TICK: usize = 1;
const CF_UNICODETEXT: u32 = 13;

// Discord Dark Palette (0xRRGGBB)
const COL_BG_VOID: u32 = 0x0E0F12;
const COL_CARD: u32 = 0x1E1F22;
const COL_ELEVATED: u32 = 0x2B2D31;
const COL_HOVER: u32 = 0x383A40;
const COL_BLURPLE: u32 = 0x5865F2;
const COL_BLURPLE_HOVER: u32 = 0x4752C4;
const COL_GREEN: u32 = 0x23A559;
const COL_GREEN_DARK: u32 = 0x193C28;
const COL_RED: u32 = 0xDA373C;
const COL_RED_HOVER: u32 = 0xB82C31;
const COL_TEXT: u32 = 0xF2F3F5;
const COL_SUBTEXT: u32 = 0xB5BAC1;
const COL_MUTED: u32 = 0x949BA4;

#[derive(Clone, Copy, PartialEq, Eq)]
enum PopupMenu {
    None,
    SourcePicker,
    AudioMenu,
    QualityMenu,
}

#[derive(Clone)]
enum UiAction {
    OpenSourcePicker,
    PickMonitor(usize),
    PickWindow(usize),
    RefreshSources,
    ClosePopup,
    ToggleDiscordQuick,
    ToggleAudioMenu,
    SetAudioMode(u8), // 0=ExcludeDiscord, 1=CapturedWindow, 2=FullSystem, 3=Muted
    ToggleStreamMute,
    ToggleQualityMenu,
    PickPreset(usize),
    ToggleEcoMode,
    StopStream,
    CopyInviteLink,
    ToggleMembersCard,
}

#[derive(Clone, Copy)]
struct RectI {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

impl RectI {
    fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }

    fn to_win_rect(&self) -> RECT {
        RECT {
            left: self.x,
            top: self.y,
            right: self.x + self.w,
            bottom: self.y + self.h,
        }
    }
}

struct HitZone {
    rect: RectI,
    action: UiAction,
}

struct VideoWorkerControl {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}

struct Backbuffer {
    mem_dc: HDC,
    hbmp: HBITMAP,
    pixels: *mut u32,
    w: i32,
    h: i32,
}

impl Backbuffer {
    fn new() -> Self {
        Self {
            mem_dc: HDC(null_mut()),
            hbmp: HBITMAP(null_mut()),
            pixels: null_mut(),
            w: 0,
            h: 0,
        }
    }

    fn ensure(&mut self, hdc_ref: HDC, w: i32, h: i32) -> bool {
        if w <= 0 || h <= 0 {
            return false;
        }
        if !self.mem_dc.0.is_null() && self.w == w && self.h == h && !self.pixels.is_null() {
            return true;
        }
        self.destroy();
        unsafe {
            let mem_dc = CreateCompatibleDC(hdc_ref);
            if mem_dc.0.is_null() {
                return false;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = null_mut();
            let Ok(hbmp) = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(mem_dc);
                return false;
            };
            if hbmp.0.is_null() || bits.is_null() {
                let _ = DeleteDC(mem_dc);
                return false;
            }
            let _ = SelectObject(mem_dc, hbmp);
            let _ = SetBkMode(mem_dc, TRANSPARENT);
            self.mem_dc = mem_dc;
            self.hbmp = hbmp;
            self.pixels = bits as *mut u32;
            self.w = w;
            self.h = h;
            true
        }
    }

    fn slice_mut(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.pixels, (self.w * self.h) as usize) }
    }

    fn destroy(&mut self) {
        unsafe {
            if !self.hbmp.0.is_null() {
                let _ = DeleteObject(self.hbmp);
                self.hbmp = HBITMAP(null_mut());
            }
            if !self.mem_dc.0.is_null() {
                let _ = DeleteDC(self.mem_dc);
                self.mem_dc = HDC(null_mut());
            }
            self.pixels = null_mut();
            self.w = 0;
            self.h = 0;
        }
    }
}

impl Drop for Backbuffer {
    fn drop(&mut self) {
        self.destroy();
    }
}

struct AppUiState {
    hub: Arc<NativeHub>,
    audio: NativeAudioPipeline,
    video_worker: Option<VideoWorkerControl>,
    latest_preview: Arc<Mutex<Option<PreviewFrame>>>,
    eco_flag: Arc<AtomicBool>,
    eco_before_tray: bool,
    in_tray: bool,

    active_source: Option<CaptureSource>,
    preset_idx: usize,
    popup: PopupMenu,
    show_members: bool,

    monitors_cache: Vec<MonitorSource>,
    windows_cache: Vec<WindowSource>,

    mouse_pos: (i32, i32),
    last_mouse_move: Instant,
    hover_hand: bool,
    hit_zones: Vec<HitZone>,

    toast_msg: String,
    toast_until: Option<Instant>,
    ram_mb: u32,
    tick_counter: u32,

    backbuf: Backbuffer,
    font_title: HFONT,
    font_ui_bold: HFONT,
    font_ui_reg: HFONT,
    font_small: HFONT,
}

impl AppUiState {
    fn new(hub: Arc<NativeHub>) -> Self {
        let audio = NativeAudioPipeline::new(hub.clone());
        unsafe {
            let font_title = create_segoe_font(24, FW_BOLD.0 as i32);
            let font_ui_bold = create_segoe_font(15, FW_BOLD.0 as i32);
            let font_ui_reg = create_segoe_font(14, FW_SEMIBOLD.0 as i32);
            let font_small = create_segoe_font(12, FW_SEMIBOLD.0 as i32);

            Self {
                hub,
                audio,
                video_worker: None,
                latest_preview: Arc::new(Mutex::new(None)),
                eco_flag: Arc::new(AtomicBool::new(false)),
                eco_before_tray: false,
                in_tray: false,
                active_source: None,
                preset_idx: 4, // 720p · 60 default
                popup: PopupMenu::None,
                show_members: true,
                monitors_cache: list_monitors(),
                windows_cache: list_open_windows(),
                mouse_pos: (0, 0),
                last_mouse_move: Instant::now(),
                hover_hand: false,
                hit_zones: Vec::with_capacity(32),
                toast_msg: String::new(),
                toast_until: None,
                ram_mb: current_ram_mb(),
                tick_counter: 0,
                backbuf: Backbuffer::new(),
                font_title,
                font_ui_bold,
                font_ui_reg,
                font_small,
            }
        }
    }

    fn show_toast(&mut self, msg: impl Into<String>) {
        self.toast_msg = msg.into();
        self.toast_until = Some(Instant::now() + Duration::from_millis(3200));
    }

    fn refresh_sources(&mut self) {
        self.monitors_cache = list_monitors();
        self.windows_cache = list_open_windows();
    }

    fn current_stream_meta(&self) -> StreamMeta {
        let preset = PRESETS[self.preset_idx];
        let muted_audio = self.audio.muted.load(Ordering::Relaxed);
        let (discord_muted, src_name, has_audio) = match self.audio.mode {
            NativeAudioMode::ExcludeDiscord => (true, "exclude-discord", !muted_audio),
            NativeAudioMode::IncludeWindowPid(_) => (true, "include-process", !muted_audio),
            NativeAudioMode::FullSystem => (false, "system", !muted_audio),
            NativeAudioMode::Muted => (true, "off", false),
        };
        StreamMeta {
            label: self
                .active_source
                .as_ref()
                .map(|s| s.label().to_string())
                .unwrap_or_else(|| "Tela".into()),
            resolution: format!("{}p", preset.height),
            fps: preset.fps,
            discord_muted,
            audio_source: src_name.into(),
            has_audio,
        }
    }

    fn start_or_restart_stream(&mut self, source: CaptureSource) {
        self.stop_video_worker_only();

        let preset = PRESETS[self.preset_idx];
        let audio_mode = match self.audio.mode {
            NativeAudioMode::IncludeWindowPid(_) => match &source {
                CaptureSource::Window { pid, .. } => NativeAudioMode::IncludeWindowPid(*pid),
                CaptureSource::Monitor { .. } => NativeAudioMode::ExcludeDiscord,
            },
            other => other,
        };

        if let Err(e) = self.audio.start(audio_mode) {
            self.show_toast(format!("Aviso Áudio: {}", e));
        }

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = stop_flag.clone();
        let preview_slot = self.latest_preview.clone();
        let eco_clone = self.eco_flag.clone();
        let hub_clone = self.hub.clone();
        let src_clone = source.clone();

        let handle = thread::Builder::new()
            .name("discam-h264-video".into())
            .spawn(move || {
                run_video_capture_and_encode_loop(
                    src_clone,
                    preset,
                    stop_clone,
                    eco_clone,
                    preview_slot,
                    hub_clone,
                );
            })
            .expect("spawn video thread");

        self.video_worker = Some(VideoWorkerControl {
            stop: stop_flag,
            handle,
        });
        self.active_source = Some(source);
        self.popup = PopupMenu::None;

        let meta = self.current_stream_meta();
        if self.hub.host_streaming.load(Ordering::Relaxed) {
            self.hub.notify_stream_meta_updated(meta);
        } else {
            self.hub.notify_stream_started(meta);
        }
        self.show_toast(format!("Transmitindo em {} ({} FPS)", preset.label, preset.fps));
    }

    fn stop_video_worker_only(&mut self) {
        if let Some(w) = self.video_worker.take() {
            w.stop.store(true, Ordering::SeqCst);
            let _ = w.handle.join();
        }
        *self.latest_preview.lock().unwrap() = None;
    }

    fn stop_entire_stream(&mut self) {
        self.stop_video_worker_only();
        self.audio.stop();
        self.active_source = None;
        self.hub.notify_stream_stopped();
        self.show_toast("Transmissão encerrada");
    }

    fn handle_action(&mut self, hwnd: HWND, action: UiAction) {
        match action {
            UiAction::OpenSourcePicker => {
                if self.popup == PopupMenu::SourcePicker {
                    self.popup = PopupMenu::None;
                } else {
                    self.refresh_sources();
                    self.popup = PopupMenu::SourcePicker;
                }
            }
            UiAction::RefreshSources => {
                self.refresh_sources();
                self.show_toast("Janelas e monitores atualizados");
            }
            UiAction::PickMonitor(idx) => {
                if let Some(m) = self.monitors_cache.get(idx).cloned() {
                    self.start_or_restart_stream(CaptureSource::Monitor {
                        index: m.index,
                        label: m.label,
                    });
                }
            }
            UiAction::PickWindow(idx) => {
                if let Some(w) = self.windows_cache.get(idx).cloned() {
                    self.start_or_restart_stream(CaptureSource::Window {
                        hwnd: w.hwnd,
                        pid: w.root_pid,
                        label: format!("{} — {}", w.name, w.title),
                    });
                }
            }
            UiAction::ClosePopup => {
                self.popup = PopupMenu::None;
            }
            UiAction::ToggleDiscordQuick => {
                let next = match self.audio.mode {
                    NativeAudioMode::ExcludeDiscord | NativeAudioMode::IncludeWindowPid(_) => {
                        NativeAudioMode::FullSystem
                    }
                    _ => NativeAudioMode::ExcludeDiscord,
                };
                self.apply_audio_mode(next);
            }
            UiAction::ToggleAudioMenu => {
                self.popup = if self.popup == PopupMenu::AudioMenu {
                    PopupMenu::None
                } else {
                    PopupMenu::AudioMenu
                };
            }
            UiAction::SetAudioMode(code) => {
                let next = match code {
                    0 => NativeAudioMode::ExcludeDiscord,
                    1 => match &self.active_source {
                        Some(CaptureSource::Window { pid, .. }) => NativeAudioMode::IncludeWindowPid(*pid),
                        _ => NativeAudioMode::ExcludeDiscord,
                    },
                    2 => NativeAudioMode::FullSystem,
                    _ => NativeAudioMode::Muted,
                };
                self.popup = PopupMenu::None;
                self.apply_audio_mode(next);
            }
            UiAction::ToggleStreamMute => {
                let prev = self.audio.muted.load(Ordering::Relaxed);
                self.audio.muted.store(!prev, Ordering::Relaxed);
                if self.active_source.is_some() {
                    self.hub.notify_stream_meta_updated(self.current_stream_meta());
                }
            }
            UiAction::ToggleQualityMenu => {
                self.popup = if self.popup == PopupMenu::QualityMenu {
                    PopupMenu::None
                } else {
                    PopupMenu::QualityMenu
                };
            }
            UiAction::PickPreset(idx) => {
                if idx < PRESETS.len() {
                    self.preset_idx = idx;
                    self.popup = PopupMenu::None;
                    if let Some(src) = self.active_source.clone() {
                        self.start_or_restart_stream(src);
                    } else {
                        self.show_toast(format!("Qualidade selecionada: {}", PRESETS[idx].label));
                    }
                }
            }
            UiAction::ToggleEcoMode => {
                let next = !self.eco_flag.load(Ordering::Relaxed);
                self.eco_flag.store(next, Ordering::Relaxed);
                if next {
                    *self.latest_preview.lock().unwrap() = None;
                    self.show_toast("Modo Economia ativo (prévia local pausada)");
                } else {
                    self.show_toast("Prévia local reativada");
                }
            }
            UiAction::StopStream => {
                self.stop_entire_stream();
            }
            UiAction::CopyInviteLink => {
                let base = self.hub.tunnel.public_url.lock().unwrap().clone();
                let room = self.hub.room_id.lock().unwrap().clone();
                let link = if base.is_empty() {
                    format!("http://localhost:3000/sala/{}", room)
                } else {
                    format!("{}/sala/{}", base, room)
                };
                if copy_to_clipboard(hwnd, &link) {
                    self.show_toast(format!("Link copiado: {}", link));
                }
            }
            UiAction::ToggleMembersCard => {
                self.show_members = !self.show_members;
            }
        }
    }

    fn apply_audio_mode(&mut self, next: NativeAudioMode) {
        self.audio.mode = next;
        if self.active_source.is_some() {
            let _ = self.audio.start(next);
            self.hub.notify_stream_meta_updated(self.current_stream_meta());
        }
        let msg = match next {
            NativeAudioMode::ExcludeDiscord => "Discord mutado na transmissão",
            NativeAudioMode::IncludeWindowPid(_) => "Capturando áudio apenas da janela escolhida",
            NativeAudioMode::FullSystem => "Capturando áudio completo do PC",
            NativeAudioMode::Muted => "Áudio da transmissão desligado",
        };
        self.show_toast(msg);
    }

    // ===================== Native Frame Rendering =====================
    fn paint(&mut self, hwnd: HWND, hdc_win: HDC) {
        let mut cr = RECT::default();
        unsafe {
            let _ = GetClientRect(hwnd, &mut cr);
        }
        let cw = (cr.right - cr.left).max(1);
        let ch = (cr.bottom - cr.top).max(1);

        if !self.backbuf.ensure(hdc_win, cw, ch) {
            return;
        }

        self.hit_zones.clear();
        let streaming = self.active_source.is_some();
        let eco = self.eco_flag.load(Ordering::Relaxed);
        let hud_hidden = streaming
            && self.popup == PopupMenu::None
            && self.last_mouse_move.elapsed() > Duration::from_millis(3600);

        // 1) Clear background + blit 100% full-window shared screen
        {
            let pixels = self.backbuf.slice_mut();
            pixels.fill(0xFF000000 | COL_BG_VOID);

            if streaming && !eco {
                if let Ok(guard) = self.latest_preview.lock() {
                    if let Some(ref frame) = *guard {
                        blit_preview_aspect_fit(frame, pixels, cw as usize, ch as usize);
                    }
                }
            }
        }

        let dc = self.backbuf.mem_dc;

        // 2) Center State Card when idle or in GPU Economy Mode
        if !streaming && self.popup == PopupMenu::None {
            let card_w = 460.min(cw - 40);
            let card_h = 220;
            let card = RectI {
                x: (cw - card_w) / 2,
                y: (ch - card_h) / 2,
                w: card_w,
                h: card_h,
            };
            self.draw_pill(card, COL_CARD, 232, 18);

            draw_text(
                dc,
                self.font_small,
                "DISCAM 1.2 · MOTOR 100% NATIVO EM RUST (ZERO NAVEGADOR)",
                RectI { x: card.x + 20, y: card.y + 24, w: card.w - 40, h: 20 },
                0x8EA1FF,
                true,
            );
            draw_text(
                dc,
                self.font_title,
                "Pronto para compartilhar",
                RectI { x: card.x + 20, y: card.y + 52, w: card.w - 40, h: 34 },
                COL_TEXT,
                true,
            );
            draw_text(
                dc,
                self.font_ui_reg,
                "Selecione um monitor ou janela de jogo. Baixíssimo uso de memória RAM.",
                RectI { x: card.x + 24, y: card.y + 92, w: card.w - 48, h: 24 },
                COL_SUBTEXT,
                true,
            );

            let btn1 = RectI { x: card.x + 38, y: card.y + 144, w: 196, h: 44 };
            let btn2 = RectI { x: card.x + 244, y: card.y + 144, w: 178, h: 44 };
            self.draw_button(dc, btn1, "Selecionar Tela / Jogo", COL_BLURPLE, COL_BLURPLE_HOVER, UiAction::OpenSourcePicker);
            self.draw_button(dc, btn2, "Copiar Link pra Ela", COL_ELEVATED, COL_HOVER, UiAction::CopyInviteLink);
        } else if streaming && eco && self.popup == PopupMenu::None {
            let card = RectI {
                x: (cw - 400) / 2,
                y: (ch - 130) / 2,
                w: 400,
                h: 130,
            };
            self.draw_pill(card, COL_CARD, 225, 16);
            draw_text(
                dc,
                self.font_ui_bold,
                "MODO ECONOMIA ATIVO — PRÉVIA PAUSADA",
                RectI { x: card.x + 16, y: card.y + 26, w: card.w - 32, h: 24 },
                0x6EE79A,
                true,
            );
            draw_text(
                dc,
                self.font_ui_reg,
                "Transmitindo normalmente com consumo mínimo de RAM/GPU.",
                RectI { x: card.x + 16, y: card.y + 58, w: card.w - 32, h: 24 },
                COL_SUBTEXT,
                true,
            );
        }

        // 3) Floating HUD Bars (Top-Left, Top-Right, Members Card, Bottom Discord Dock)
        if !hud_hidden {
            self.draw_top_bars(dc, cw);
            self.draw_bottom_dock(dc, cw, ch);
        }

        // 4) Floating Popover Modals (Source Picker, Audio Menu, Quality Menu)
        match self.popup {
            PopupMenu::SourcePicker => self.draw_source_picker_modal(dc, cw, ch),
            PopupMenu::AudioMenu => self.draw_audio_menu(dc, cw, ch),
            PopupMenu::QualityMenu => self.draw_quality_menu(dc, cw, ch),
            PopupMenu::None => {}
        }

        // 5) Floating Toast Notification
        if let Some(until) = self.toast_until {
            if Instant::now() < until {
                let tw = (self.toast_msg.len() as i32 * 7 + 44).clamp(220, cw - 32);
                let tr = RectI { x: 16, y: 58, w: tw, h: 36 };
                self.draw_pill(tr, 0x16171A, 240, 10);
                draw_text(
                    dc,
                    self.font_ui_reg,
                    &self.toast_msg,
                    RectI { x: tr.x + 14, y: tr.y, w: tr.w - 28, h: tr.h },
                    0x79F0A3,
                    false,
                );
            } else {
                self.toast_until = None;
            }
        }

        // Final single-pass BitBlt to window!
        unsafe {
            let _ = BitBlt(hdc_win, 0, 0, cw, ch, dc, 0, 0, SRCCOPY);
        }
    }

    fn draw_top_bars(&mut self, dc: HDC, cw: i32) {
        let mut x = 14;
        let y = 14;

        if self.active_source.is_some() {
            let live_r = RectI { x, y, w: 74, h: 32 };
            self.draw_pill(live_r, COL_RED, 240, 16);
            draw_text(dc, self.font_small, "AO VIVO", live_r, COL_TEXT, true);
            x += 82;
        }

        let room = self.hub.room_id.lock().unwrap().clone();
        let room_label = format!("# {}", room);
        let rw = (room_label.len() as i32 * 8 + 26).clamp(110, 220);
        let room_r = RectI { x, y, w: rw, h: 32 };
        self.draw_pill(room_r, COL_CARD, 220, 16);
        draw_text(dc, self.font_ui_bold, &room_label, room_r, COL_TEXT, true);
        x += rw + 8;

        // Discord Filter Shield
        let discord_filtered = matches!(
            self.audio.mode,
            NativeAudioMode::ExcludeDiscord | NativeAudioMode::IncludeWindowPid(_)
        );
        if discord_filtered {
            let sh_r = RectI { x, y, w: 124, h: 32 };
            self.draw_pill(sh_r, COL_GREEN_DARK, 230, 16);
            draw_text(dc, self.font_small, "Discord Mutado", sh_r, 0x79F0A3, true);
            x += 132;
        }

        // Copy HTTPS Tunnel Link button
        let tunnel_ready = !self.hub.tunnel.public_url.lock().unwrap().is_empty();
        let link_txt = if tunnel_ready {
            "Copiar Link HTTPS"
        } else {
            "Gerando Link..."
        };
        let link_r = RectI { x, y, w: 146, h: 32 };
        self.draw_button(dc, link_r, link_txt, COL_ELEVATED, COL_HOVER, UiAction::CopyInviteLink);
        x += 154;

        // Live RAM Telemetry Pill!
        let ram_r = RectI { x, y, w: 94, h: 32 };
        self.draw_pill(ram_r, COL_CARD, 210, 16);
        draw_text(
            dc,
            self.font_small,
            &format!("RAM: {} MB", self.ram_mb),
            ram_r,
            COL_SUBTEXT,
            true,
        );

        // Top-Right Members Toggle + TURN Status
        let members = self.hub.members_snapshot();
        let mem_btn = RectI {
            x: cw - 134,
            y,
            w: 120,
            h: 32,
        };
        let mem_col = if self.show_members { COL_BLURPLE } else { COL_ELEVATED };
        self.draw_button(
            dc,
            mem_btn,
            &format!("Membros ({})", members.len()),
            mem_col,
            COL_BLURPLE_HOVER,
            UiAction::ToggleMembersCard,
        );

        let turn_ok = self.hub.load_turn_config().is_configured();
        let turn_r = RectI {
            x: mem_btn.x - 86,
            y,
            w: 78,
            h: 32,
        };
        self.draw_pill(turn_r, COL_CARD, 220, 16);
        draw_text(
            dc,
            self.font_small,
            if turn_ok { "TURN OK" } else { "Sem TURN" },
            turn_r,
            if turn_ok { 0x6EE79A } else { COL_MUTED },
            true,
        );

        // Floating Collapsible Discord Members Card
        if self.show_members {
            let card_h = 40 + (members.len() as i32 * 30).min(180);
            let mc = RectI {
                x: cw - 246,
                y: 54,
                w: 232,
                h: card_h,
            };
            self.draw_pill(mc, COL_CARD, 232, 14);
            let viewers_cnt = self.hub.active_webrtc_viewers.load(Ordering::Relaxed);
            draw_text(
                dc,
                self.font_small,
                &format!("NA SALA · {} ASSISTINDO", viewers_cnt),
                RectI { x: mc.x + 12, y: mc.y + 8, w: mc.w - 24, h: 20 },
                COL_MUTED,
                false,
            );

            for (i, m) in members.iter().take(6).enumerate() {
                let ry = mc.y + 34 + (i as i32 * 28);
                let dot_r = RectI { x: mc.x + 12, y: ry + 7, w: 10, h: 10 };
                self.draw_pill(
                    dot_r,
                    if m.is_streaming { COL_RED } else { COL_GREEN },
                    255,
                    5,
                );
                draw_text(
                    dc,
                    self.font_ui_reg,
                    &format!("{} ({})", m.name, m.device),
                    RectI { x: mc.x + 28, y: ry, w: mc.w - 38, h: 24 },
                    COL_TEXT,
                    false,
                );
            }
        }
    }

    fn draw_bottom_dock(&mut self, dc: HDC, cw: i32, ch: i32) {
        let streaming = self.active_source.is_some();
        let dock_w = if streaming { 726.min(cw - 24) } else { 510.min(cw - 24) };
        let dock = RectI {
            x: (cw - dock_w) / 2,
            y: ch - 64,
            w: dock_w,
            h: 50,
        };
        self.draw_pill(dock, COL_CARD, 230, 25);

        let mut bx = dock.x + 8;
        let by = dock.y + 7;

        // 1) Select / Switch Screen
        let s_lbl = if streaming { "Trocar Tela" } else { "Selecionar Tela" };
        let b_screen = RectI { x: bx, y: by, w: 126, h: 36 };
        self.draw_button(dc, b_screen, s_lbl, COL_BLURPLE, COL_BLURPLE_HOVER, UiAction::OpenSourcePicker);
        bx += 132;

        // 2) Discord Mute Toggle + Caret
        let d_active = matches!(
            self.audio.mode,
            NativeAudioMode::ExcludeDiscord | NativeAudioMode::IncludeWindowPid(_)
        );
        let d_lbl = match self.audio.mode {
            NativeAudioMode::ExcludeDiscord => "Sem Discord",
            NativeAudioMode::IncludeWindowPid(_) => "Só 1 Jogo",
            NativeAudioMode::FullSystem => "Áudio PC",
            NativeAudioMode::Muted => "Sem Áudio",
        };
        let b_disc = RectI { x: bx, y: by, w: 106, h: 36 };
        self.draw_button(
            dc,
            b_disc,
            d_lbl,
            if d_active { COL_GREEN } else { COL_ELEVATED },
            if d_active { 0x1E8E4C } else { COL_HOVER },
            UiAction::ToggleDiscordQuick,
        );
        bx += 108;

        let b_caret = RectI { x: bx, y: by, w: 28, h: 36 };
        self.draw_button(dc, b_caret, "▾", COL_ELEVATED, COL_HOVER, UiAction::ToggleAudioMenu);
        bx += 34;

        // 3) Audio Mute + Live Meter
        let is_muted = self.audio.muted.load(Ordering::Relaxed);
        let b_mute = RectI { x: bx, y: by, w: 106, h: 36 };
        self.draw_button(
            dc,
            b_mute,
            if is_muted { "Mudo" } else { "Som ON" },
            if is_muted { COL_RED } else { COL_ELEVATED },
            COL_HOVER,
            UiAction::ToggleStreamMute,
        );
        // Draw tiny green level bar at bottom of Som ON button
        let lvl = self.audio.level_pct.load(Ordering::Relaxed) as i32;
        if lvl > 0 && !is_muted {
            let bar_w = ((b_mute.w - 24) * lvl / 100).max(2);
            self.draw_pill(
                RectI { x: b_mute.x + 12, y: b_mute.y + 29, w: bar_w, h: 3 },
                0x5EE28D,
                255,
                2,
            );
        }
        bx += 112;

        // 4) Quality / FPS Selector
        let q_lbl = format!("{} ▾", PRESETS[self.preset_idx].label);
        let b_qual = RectI { x: bx, y: by, w: 108, h: 36 };
        self.draw_button(dc, b_qual, &q_lbl, COL_ELEVATED, COL_HOVER, UiAction::ToggleQualityMenu);
        bx += 114;

        if streaming {
            // 5) GPU Economy Toggle
            let eco = self.eco_flag.load(Ordering::Relaxed);
            let b_eco = RectI { x: bx, y: by, w: 98, h: 36 };
            self.draw_button(
                dc,
                b_eco,
                "Economia",
                if eco { COL_GREEN } else { COL_ELEVATED },
                COL_HOVER,
                UiAction::ToggleEcoMode,
            );
            bx += 104;

            // 6) Stop Stream Red Button
            let b_stop = RectI { x: bx, y: by, w: 98, h: 36 };
            self.draw_button(dc, b_stop, "Encerrar", COL_RED, COL_RED_HOVER, UiAction::StopStream);
        }
    }

    fn draw_source_picker_modal(&mut self, dc: HDC, cw: i32, ch: i32) {
        let mw = 520.min(cw - 32);
        let mh = 430.min(ch - 80);
        let modal = RectI {
            x: (cw - mw) / 2,
            y: (ch - mh) / 2 - 10,
            w: mw,
            h: mh,
        };
        self.draw_pill(modal, 0x18191C, 248, 16);

        draw_text(
            dc,
            self.font_ui_bold,
            "Selecionar Monitor, Janela ou Jogo",
            RectI { x: modal.x + 18, y: modal.y + 14, w: modal.w - 170, h: 28 },
            COL_TEXT,
            false,
        );

        let ref_btn = RectI { x: modal.x + modal.w - 156, y: modal.y + 13, w: 78, h: 28 };
        self.draw_button(dc, ref_btn, "Atualizar", COL_ELEVATED, COL_HOVER, UiAction::RefreshSources);

        let cls_btn = RectI { x: modal.x + modal.w - 70, y: modal.y + 13, w: 54, h: 28 };
        self.draw_button(dc, cls_btn, "Fechar", COL_ELEVATED, COL_RED, UiAction::ClosePopup);

        let mut ry = modal.y + 52;
        draw_text(
            dc,
            self.font_small,
            "MONITORES (CAPTURA DIRETA DXGI GPU)",
            RectI { x: modal.x + 18, y: ry, w: modal.w - 36, h: 18 },
            COL_MUTED,
            false,
        );
        ry += 22;

        let mons = self.monitors_cache.clone();
        for (idx, m) in mons.iter().enumerate() {
            if ry + 34 > modal.y + modal.h - 14 {
                break;
            }
            let row = RectI { x: modal.x + 16, y: ry, w: modal.w - 32, h: 32 };
            self.draw_button_left(dc, row, &format!("Monitor: {}", m.label), COL_ELEVATED, COL_BLURPLE, UiAction::PickMonitor(idx));
            ry += 36;
        }

        ry += 8;
        draw_text(
            dc,
            self.font_small,
            "JANELAS E JOGOS ABERTOS",
            RectI { x: modal.x + 18, y: ry, w: modal.w - 36, h: 18 },
            COL_MUTED,
            false,
        );
        ry += 22;

        let wins = self.windows_cache.clone();
        for (idx, w) in wins.iter().enumerate() {
            if ry + 34 > modal.y + modal.h - 12 {
                break;
            }
            let row = RectI { x: modal.x + 16, y: ry, w: modal.w - 32, h: 31 };
            let lbl = format!("{}  —  {}", w.name, w.title);
            self.draw_button_left(dc, row, &lbl, COL_CARD, COL_BLURPLE, UiAction::PickWindow(idx));
            ry += 35;
        }
    }

    fn draw_audio_menu(&mut self, dc: HDC, cw: i32, ch: i32) {
        let menu = RectI {
            x: (cw - 290) / 2,
            y: ch - 246,
            w: 290,
            h: 172,
        };
        self.draw_pill(menu, 0x18191C, 246, 14);
        let items = [
            (0u8, "Mutar Discord (Sistema sem Discord)", matches!(self.audio.mode, NativeAudioMode::ExcludeDiscord)),
            (1u8, "Apenas o Áudio da Janela Capturada", matches!(self.audio.mode, NativeAudioMode::IncludeWindowPid(_))),
            (2u8, "Áudio Completo do Sistema", matches!(self.audio.mode, NativeAudioMode::FullSystem)),
            (3u8, "Sem Áudio (Mudo)", matches!(self.audio.mode, NativeAudioMode::Muted)),
        ];
        for (i, (code, txt, active)) in items.iter().enumerate() {
            let r = RectI {
                x: menu.x + 10,
                y: menu.y + 10 + (i as i32 * 39),
                w: menu.w - 20,
                h: 34,
            };
            self.draw_button_left(
                dc,
                r,
                txt,
                if *active { COL_GREEN } else { COL_ELEVATED },
                COL_HOVER,
                UiAction::SetAudioMode(*code),
            );
        }
    }

    fn draw_quality_menu(&mut self, dc: HDC, cw: i32, ch: i32) {
        let h = 16 + (PRESETS.len() as i32 * 33);
        let menu = RectI {
            x: (cw - 200) / 2 + 80,
            y: ch - 72 - h,
            w: 190,
            h,
        };
        self.draw_pill(menu, 0x18191C, 246, 14);
        for (idx, p) in PRESETS.iter().enumerate() {
            let r = RectI {
                x: menu.x + 10,
                y: menu.y + 8 + (idx as i32 * 33),
                w: menu.w - 20,
                h: 29,
            };
            let active = idx == self.preset_idx;
            self.draw_button(
                dc,
                r,
                p.label,
                if active { COL_BLURPLE } else { COL_ELEVATED },
                COL_HOVER,
                UiAction::PickPreset(idx),
            );
        }
    }

    fn draw_button(&mut self, dc: HDC, rect: RectI, label: &str, bg: u32, hover_bg: u32, action: UiAction) {
        let hovered = rect.contains(self.mouse_pos.0, self.mouse_pos.1);
        let color = if hovered { hover_bg } else { bg };
        self.draw_pill(rect, color, 245, rect.h / 2);
        draw_text(dc, self.font_ui_reg, label, rect, COL_TEXT, true);
        self.hit_zones.push(HitZone { rect, action });
    }

    fn draw_button_left(&mut self, dc: HDC, rect: RectI, label: &str, bg: u32, hover_bg: u32, action: UiAction) {
        let hovered = rect.contains(self.mouse_pos.0, self.mouse_pos.1);
        let color = if hovered { hover_bg } else { bg };
        self.draw_pill(rect, color, 245, 8);
        draw_text(
            dc,
            self.font_ui_reg,
            label,
            RectI { x: rect.x + 12, y: rect.y, w: rect.w - 24, h: rect.h },
            COL_TEXT,
            false,
        );
        self.hit_zones.push(HitZone { rect, action });
    }

    fn draw_pill(&mut self, rect: RectI, rgb: u32, alpha: u32, radius: i32) {
        let bw = self.backbuf.w;
        let bh = self.backbuf.h;
        let pixels = self.backbuf.slice_mut();
        fill_rounded_rect_alpha(pixels, bw, bh, rect, rgb, alpha, radius);
    }
}

impl Drop for AppUiState {
    fn drop(&mut self) {
        self.stop_video_worker_only();
        self.audio.stop();
        unsafe {
            let _ = DeleteObject(self.font_title);
            let _ = DeleteObject(self.font_ui_bold);
            let _ = DeleteObject(self.font_ui_reg);
            let _ = DeleteObject(self.font_small);
        }
    }
}

// ===================== Video Capture + H.264 Encode + RTP Loop =====================
pub fn run_video_capture_and_encode_loop(
    source: CaptureSource,
    preset: VideoPreset,
    stop: Arc<AtomicBool>,
    eco_flag: Arc<AtomicBool>,
    preview_slot: Arc<Mutex<Option<PreviewFrame>>>,
    hub: Arc<NativeHub>,
) {
    // Initialize Media Foundation + COM Multithreaded FIRST before D3D11/DXGI on this worker thread!
    let Ok(mut encoder) = MfH264Encoder::new(preset) else {
        return;
    };
    hub.dbg_enc_ok.store(1, Ordering::Relaxed);
    let mut capturer = ScreenCapturer::new(source);

    let frame_interval = Duration::from_nanos(1_000_000_000u64 / (preset.fps.max(1) as u64));
    let mut nv12_buf = Vec::with_capacity((preset.width * preset.height * 3 / 2) as usize);
    let mut packets = Vec::with_capacity(4);
    let mut next_tick = Instant::now();
    let mut frames_since_idr: u32 = preset.fps;

    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if now < next_tick {
            thread::sleep(next_tick - now);
        }
        next_tick = Instant::now() + frame_interval;

        let has_viewers = hub.active_webrtc_viewers.load(Ordering::Relaxed) > 0;
        let want_preview = !eco_flag.load(Ordering::Relaxed);

        // If nobody is watching yet AND Economy Mode is on, sleep gently to use 0.0% CPU!
        if !has_viewers && !want_preview {
            thread::sleep(Duration::from_millis(60));
            continue;
        }

        if let Some(prev_opt) = capturer.capture_nv12_and_preview(
            preset.width,
            preset.height,
            &mut nv12_buf,
            want_preview,
        ) {
            hub.dbg_cap_frames.fetch_add(1, Ordering::Relaxed);
            if want_preview {
                if let Some(prev) = prev_opt {
                    if let Ok(mut slot) = preview_slot.lock() {
                        *slot = Some(prev);
                    }
                }
            }

            // Only run H.264 encoder when at least 1 WebRTC viewer is connected (saves even more CPU when idle!)
            if has_viewers {
                if hub.force_idr.swap(false, Ordering::SeqCst) || frames_since_idr >= preset.fps {
                    encoder.force_keyframe();
                    frames_since_idr = 0;
                } else {
                    frames_since_idr += 1;
                }

                if encoder.encode_nv12(&nv12_buf, &mut packets).is_ok() {
                    for pkt in packets.drain(..) {
                        let is_idr = is_idr_packet(&pkt);
                        hub.dbg_enc_pkts.fetch_add(1, Ordering::Relaxed);
                        if is_idr {
                            hub.dbg_idr_pkts.fetch_add(1, Ordering::Relaxed);
                        }
                        let data = Bytes::from(pkt);
                        hub.rt_handle
                            .block_on(hub.broadcast_video_sample(data, is_idr, frame_interval));
                    }
                }
            }
        }
    }
}

// ===================== Drawing & Win32 Window Helpers =====================
fn blit_preview_aspect_fit(frame: &PreviewFrame, dst: &mut [u32], cw: usize, ch: usize) {
    let fw = frame.width as usize;
    let fh = frame.height as usize;
    if fw == 0 || fh == 0 || cw == 0 || ch == 0 {
        return;
    }
    let scale = (cw as f32 / fw as f32).min(ch as f32 / fh as f32);
    let tw = ((fw as f32 * scale) as usize).clamp(1, cw);
    let th = ((fh as f32 * scale) as usize).clamp(1, ch);
    let ox = (cw - tw) / 2;
    let oy = (ch - th) / 2;

    let x_step = ((fw << 16) / tw).max(1);
    let y_step = ((fh << 16) / th).max(1);

    for dy in 0..th {
        let sy = ((dy * y_step) >> 16).min(fh - 1);
        let srow = &frame.bgra[sy * fw..(sy + 1) * fw];
        let drow = &mut dst[(oy + dy) * cw + ox..(oy + dy) * cw + ox + tw];
        let mut sx_fp = 0usize;
        for px in drow.iter_mut() {
            let sx = (sx_fp >> 16).min(fw - 1);
            sx_fp += x_step;
            *px = srow[sx];
        }
    }
}

fn fill_rounded_rect_alpha(
    pixels: &mut [u32],
    bw: i32,
    bh: i32,
    r: RectI,
    rgb: u32,
    alpha: u32,
    radius: i32,
) {
    let x0 = r.x.max(0);
    let y0 = r.y.max(0);
    let x1 = (r.x + r.w).min(bw);
    let y1 = (r.y + r.h).min(bh);
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let sr = (rgb >> 16) & 0xFF;
    let sg = (rgb >> 8) & 0xFF;
    let sb = rgb & 0xFF;
    let rad = radius.min(r.w / 2).min(r.h / 2).max(0);
    let r2 = rad * rad;

    for y in y0..y1 {
        let dy = if y < r.y + rad {
            r.y + rad - 1 - y
        } else if y >= r.y + r.h - rad {
            y - (r.y + r.h - rad)
        } else {
            0
        };

        let row = &mut pixels[(y * bw) as usize..((y + 1) * bw) as usize];
        for x in x0..x1 {
            let dx = if x < r.x + rad {
                r.x + rad - 1 - x
            } else if x >= r.x + r.w - rad {
                x - (r.x + r.w - rad)
            } else {
                0
            };

            if dx > 0 && dy > 0 {
                let d2 = dx * dx + dy * dy;
                if d2 > r2 {
                    continue;
                }
            }

            let dst = row[x as usize];
            let dr = (dst >> 16) & 0xFF;
            let dg = (dst >> 8) & 0xFF;
            let db = dst & 0xFF;

            let inv = 255 - alpha;
            let nr = (sr * alpha + dr * inv) >> 8;
            let ng = (sg * alpha + dg * inv) >> 8;
            let nb = (sb * alpha + db * inv) >> 8;
            row[x as usize] = 0xFF000000 | (nr << 16) | (ng << 8) | nb;
        }
    }
}

fn draw_text(dc: HDC, font: HFONT, text: &str, rect: RectI, rgb: u32, center: bool) {
    unsafe {
        let _ = SelectObject(dc, font);
        // Convert 0xRRGGBB -> Win32 COLORREF (0x00BBGGRR)
        let bgr = ((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF);
        let _ = SetTextColor(dc, COLORREF(bgr));
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let mut r = rect.to_win_rect();
        let flags = DT_SINGLELINE
            | DT_VCENTER
            | DT_NOPREFIX
            | DT_END_ELLIPSIS
            | if center { DT_CENTER } else { DT_LEFT };
        let _ = DrawTextW(dc, &mut wide, &mut r, flags);
    }
}

unsafe fn create_segoe_font(height: i32, weight: i32) -> HFONT {
    let face: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
    CreateFontW(
        -height,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        DEFAULT_CHARSET.0 as u32,
        0,
        0,
        CLEARTYPE_QUALITY.0 as u32,
        0,
        PCWSTR(face.as_ptr()),
    )
}

fn copy_to_clipboard(hwnd: HWND, text: &str) -> bool {
    unsafe {
        if OpenClipboard(hwnd).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let wide: Vec<u16> = format!("{}\0", text).encode_utf16().collect();
        let byte_len = wide.len() * 2;
        if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, byte_len) {
            let ptr = GlobalLock(hmem);
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, ptr as *mut u8, byte_len);
                let _ = GlobalUnlock(hmem);
                let _ = SetClipboardData(CF_UNICODETEXT, HANDLE(hmem.0));
            }
        }
        let _ = CloseClipboard();
        true
    }
}

// Thread-local UI state pointer for Win32 wndproc
thread_local! {
    static UI_STATE: std::cell::RefCell<Option<AppUiState>> = const { std::cell::RefCell::new(None) };
}

pub fn run_native_gui(hub: Arc<NativeHub>) {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        UI_STATE.with(|cell| {
            *cell.borrow_mut() = Some(AppUiState::new(hub));
        });

        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("DisCAMNativeWindowClass");

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);

        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class_name,
            w!("DisCAM 1.2 — Painel Nativo Rust"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1240,
            720,
            None,
            None,
            hinstance,
            Some(null()),
        )
        .expect("CreateWindowExW failed");

        let _ = ShowWindow(hwnd, SW_SHOW);
        // 30 Hz lightweight UI repaint & telemetry timer (~33ms)
        let _ = SetTimer(hwnd, TIMER_UI_TICK, 33, None);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        UI_STATE.with(|cell| {
            *cell.borrow_mut() = None;
        });
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),

        WM_SIZE => {
            if wparam.0 == SIZE_MINIMIZED {
                // Hide window into Windows System Tray and pause local preview for 0% UI overhead!
                UI_STATE.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(ref mut st) = *guard {
                            if !st.in_tray {
                                st.in_tray = true;
                                st.eco_before_tray = st.eco_flag.load(Ordering::Relaxed);
                                st.eco_flag.store(true, Ordering::Relaxed);
                            }
                        }
                    }
                });
                tray_add(hwnd);
                let _ = ShowWindow(hwnd, SW_HIDE);
            } else {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }

        WM_TRAYICON => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            if ev == WM_LBUTTONUP || ev == WM_LBUTTONDBLCLK {
                restore_from_tray(hwnd);
            } else if ev == WM_RBUTTONUP {
                if let Ok(menu) = CreatePopupMenu() {
                    let _ = AppendMenuW(menu, MF_STRING, 1001, w!("Abrir DisCAM"));
                    let _ = AppendMenuW(menu, MF_STRING, 1002, w!("Encerrar DisCAM"));
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let _ = SetForegroundWindow(hwnd);
                    let cmd = TrackPopupMenu(
                        menu,
                        TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD,
                        pt.x,
                        pt.y,
                        0,
                        hwnd,
                        None,
                    );
                    let _ = DestroyMenu(menu);
                    if cmd.0 == 1001 {
                        restore_from_tray(hwnd);
                    } else if cmd.0 == 1002 {
                        tray_remove(hwnd);
                        let _ = DestroyWindow(hwnd);
                    }
                }
            }
            LRESULT(0)
        }

        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            UI_STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(ref mut st) = *guard {
                        st.mouse_pos = (x, y);
                        st.last_mouse_move = Instant::now();
                        st.hover_hand = st.hit_zones.iter().any(|z| z.rect.contains(x, y));
                    }
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }

        WM_SETCURSOR => {
            let mut use_hand = false;
            UI_STATE.with(|cell| {
                if let Ok(guard) = cell.try_borrow() {
                    if let Some(ref st) = *guard {
                        use_hand = st.hover_hand;
                    }
                }
            });
            if use_hand && (lparam.0 & 0xFFFF) == 1 {
                if let Ok(cur) = LoadCursorW(None, IDC_HAND) {
                    let _ = SetCursor(cur);
                    return LRESULT(1);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let _ = POINT { x, y };
            UI_STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(ref mut st) = *guard {
                        st.mouse_pos = (x, y);
                        st.last_mouse_move = Instant::now();
                        if let Some(act) = st
                            .hit_zones
                            .iter()
                            .rev()
                            .find(|z| z.rect.contains(x, y))
                            .map(|z| z.action.clone())
                        {
                            st.handle_action(hwnd, act);
                        } else if st.popup != PopupMenu::None {
                            st.popup = PopupMenu::None;
                        }
                    }
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }

        WM_TIMER => {
            if wparam.0 == TIMER_UI_TICK {
                let mut should_repaint = false;
                UI_STATE.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(ref mut st) = *guard {
                            st.tick_counter = st.tick_counter.wrapping_add(1);
                            // Update RAM & hot-check Discord PID every ~60 ticks (~2 seconds)
                            if st.tick_counter % 60 == 0 {
                                st.ram_mb = current_ram_mb();
                                st.audio.check_discord_hot_reload();
                                should_repaint = true;
                            }
                            if st.active_source.is_some() && !st.eco_flag.load(Ordering::Relaxed) {
                                should_repaint = true;
                            } else if st.toast_until.is_some() {
                                should_repaint = true;
                            }
                        }
                    }
                });
                if should_repaint {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }

        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            UI_STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(ref mut st) = *guard {
                        st.paint(hwnd, hdc);
                    }
                }
            });
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }

        WM_DESTROY => {
            tray_remove(hwnd);
            PostQuitMessage(0);
            LRESULT(0)
        }

        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn restore_from_tray(hwnd: HWND) {
    tray_remove(hwnd);
    UI_STATE.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            if let Some(ref mut st) = *guard {
                if st.in_tray {
                    st.in_tray = false;
                    st.eco_flag.store(st.eco_before_tray, Ordering::Relaxed);
                }
            }
        }
    });
    let _ = ShowWindow(hwnd, SW_RESTORE);
    let _ = SetForegroundWindow(hwnd);
    let _ = InvalidateRect(hwnd, None, false);
}
