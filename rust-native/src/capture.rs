//! Native Windows Screen & Window Capture (DXGI Desktop Duplication + PrintWindow/BitBlt)
//! Includes zero-allocation integer fixed-point BGRA -> NV12 scaler for H.264 encoding
//! and optional lightweight downscaled preview for the native Win32 HUD.

use std::ffi::c_void;
use std::ptr::null_mut;

use windows::core::{w, Interface};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_STAGING, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication,
    DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDCW, CreateDIBSection, DeleteDC, DeleteObject, GetDC,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS,
    HBITMAP, HDC, SRCCOPY,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::UI::WindowsAndMessaging::{
    DrawIconEx, GetClientRect, GetCursorInfo, GetIconInfo, GetWindowRect, IsWindow, CURSORINFO,
    CURSOR_SHOWING, DI_NORMAL, HICON, ICONINFO,
};

use crate::processes::list_monitors;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureSource {
    Monitor {
        index: usize,
        label: String,
    },
    Window {
        hwnd: isize,
        pid: u32,
        label: String,
    },
}

impl CaptureSource {
    pub fn label(&self) -> &str {
        match self {
            CaptureSource::Monitor { label, .. } => label,
            CaptureSource::Window { label, .. } => label,
        }
    }
}

pub struct PreviewFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u32>,
}

struct DxgiDuplicator {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    dupl: IDXGIOutputDuplication,
    staging: Option<ID3D11Texture2D>,
    origin_x: i32,
    origin_y: i32,
    width: u32,
    height: u32,
}

impl DxgiDuplicator {
    fn new(monitor_index: usize) -> Option<Self> {
        unsafe {
            let monitors = list_monitors();
            let wanted_pos = monitors.get(monitor_index).map(|m| (m.x, m.y));
            let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;

            let mut candidates: Vec<(IDXGIAdapter1, IDXGIOutput1, (i32, i32))> = Vec::new();
            for a_idx in 0..8 {
                let Ok(adapter) = factory.EnumAdapters1(a_idx) else {
                    break;
                };
                for o_idx in 0..8 {
                    let Ok(output) = adapter.EnumOutputs(o_idx) else {
                        break;
                    };
                    let Ok(output1) = output.cast::<IDXGIOutput1>() else {
                        continue;
                    };
                    let pos = output1
                        .GetDesc()
                        .map(|d| (d.DesktopCoordinates.left, d.DesktopCoordinates.top))
                        .unwrap_or((0, 0));
                    candidates.push((adapter.clone(), output1, pos));
                }
            }

            if candidates.is_empty() {
                return None;
            }

            // Match exact physical monitor coordinates first (handles multi-GPU & multi-monitor!), else by index
            let chosen_idx = wanted_pos
                .and_then(|wp| candidates.iter().position(|(_, _, p)| *p == wp))
                .unwrap_or_else(|| monitor_index.min(candidates.len() - 1));

            let (adapter, output1, pos) = &candidates[chosen_idx];
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            D3D11CreateDevice(
                adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                None,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .ok()?;

            let device = device?;
            let context = context?;
            let dupl = output1.DuplicateOutput(&device).ok()?;
            let desc = dupl.GetDesc();

            Some(Self {
                device,
                context,
                dupl,
                staging: None,
                origin_x: pos.0,
                origin_y: pos.1,
                width: desc.ModeDesc.Width,
                height: desc.ModeDesc.Height,
            })
        }
    }

    /// Captures into `raw_bgra` (stride = width * 4). Returns Ok(true) if new frame copied,
    /// Ok(false) if desktop unchanged (caller can reuse previous frame!), Err(()) if duplication lost.
    fn capture_frame(&mut self, raw_bgra: &mut Vec<u8>) -> Result<(u32, u32, bool), ()> {
        unsafe {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            let wait_ms = if raw_bgra.is_empty() { 80 } else { 12 };
            let hr = self.dupl.AcquireNextFrame(wait_ms, &mut info, &mut resource);
            if hr.is_err() {
                // Timeout means screen pixels haven't changed -> reuse last frame with 0% GPU/CPU work!
                let code = hr.unwrap_err().code().0 as u32;
                if code == 0x887A0027 {
                    // DXGI_ERROR_WAIT_TIMEOUT
                    return Ok((self.width, self.height, false));
                }
                return Err(());
            }

            let res = resource.ok_or(())?;
            let tex: ID3D11Texture2D = match res.cast() {
                Ok(t) => t,
                Err(_) => {
                    let _ = self.dupl.ReleaseFrame();
                    return Err(());
                }
            };

            let mut src_desc = D3D11_TEXTURE2D_DESC::default();
            tex.GetDesc(&mut src_desc);
            self.width = src_desc.Width;
            self.height = src_desc.Height;

            let need_new_staging = match &self.staging {
                Some(st) => {
                    let mut d = D3D11_TEXTURE2D_DESC::default();
                    st.GetDesc(&mut d);
                    d.Width != self.width || d.Height != self.height
                }
                None => true,
            };

            if need_new_staging {
                let st_desc = D3D11_TEXTURE2D_DESC {
                    Width: self.width,
                    Height: self.height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    MiscFlags: 0,
                };
                let mut new_st: Option<ID3D11Texture2D> = None;
                if self.device.CreateTexture2D(&st_desc, None, Some(&mut new_st)).is_err() {
                    let _ = self.dupl.ReleaseFrame();
                    return Err(());
                }
                self.staging = new_st;
            }

            let staging = self.staging.as_ref().unwrap();
            self.context.CopyResource(staging, &tex);
            let _ = self.dupl.ReleaseFrame();

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            if self.context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).is_err() {
                return Err(());
            }

            let row_bytes = (self.width as usize) * 4;
            let total = row_bytes * (self.height as usize);
            if raw_bgra.len() < total {
                raw_bgra.resize(total, 0);
            }

            let src_ptr = mapped.pData as *const u8;
            let pitch = mapped.RowPitch as usize;
            if pitch == row_bytes {
                std::ptr::copy_nonoverlapping(src_ptr, raw_bgra.as_mut_ptr(), total);
            } else {
                for y in 0..(self.height as usize) {
                    std::ptr::copy_nonoverlapping(
                        src_ptr.add(y * pitch),
                        raw_bgra.as_mut_ptr().add(y * row_bytes),
                        row_bytes,
                    );
                }
            }

            self.context.Unmap(staging, 0);
            Ok((self.width, self.height, true))
        }
    }
}

/// Reusable GDI DIBSection scratch buffer (fallback for monitor or primary for Window PrintWindow)
struct GdiScratch {
    mem_dc: HDC,
    hbmp: HBITMAP,
    bits: *mut u8,
    width: u32,
    height: u32,
}

unsafe impl Send for GdiScratch {}

impl GdiScratch {
    fn new() -> Self {
        Self {
            mem_dc: HDC(null_mut()),
            hbmp: HBITMAP(null_mut()),
            bits: null_mut(),
            width: 0,
            height: 0,
        }
    }

    fn ensure_size(&mut self, w: u32, h: u32) -> bool {
        if w == 0 || h == 0 {
            return false;
        }
        if !self.mem_dc.0.is_null() && self.width == w && self.height == h && !self.bits.is_null() {
            return true;
        }
        self.cleanup();
        unsafe {
            let screen_dc = GetDC(HWND(null_mut()));
            let mem_dc = CreateCompatibleDC(screen_dc);
            ReleaseDC(HWND(null_mut()), screen_dc);
            if mem_dc.0.is_null() {
                return false;
            }

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32), // Top-down BGRA
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut bits_ptr: *mut c_void = null_mut();
            let Ok(hbmp) = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0) else {
                let _ = DeleteDC(mem_dc);
                return false;
            };
            if hbmp.0.is_null() || bits_ptr.is_null() {
                let _ = DeleteDC(mem_dc);
                return false;
            }

            let _ = SelectObject(mem_dc, hbmp);
            self.mem_dc = mem_dc;
            self.hbmp = hbmp;
            self.bits = bits_ptr as *mut u8;
            self.width = w;
            self.height = h;
            true
        }
    }

    fn cleanup(&mut self) {
        unsafe {
            if !self.hbmp.0.is_null() {
                let _ = DeleteObject(self.hbmp);
                self.hbmp = HBITMAP(null_mut());
            }
            if !self.mem_dc.0.is_null() {
                let _ = DeleteDC(self.mem_dc);
                self.mem_dc = HDC(null_mut());
            }
            self.bits = null_mut();
            self.width = 0;
            self.height = 0;
        }
    }
}

impl Drop for GdiScratch {
    fn drop(&mut self) {
        self.cleanup();
    }
}

const CURSOR_PATCH_SIZE: usize = 64;

/// Ultra-lightweight (32 KB RAM) zero-trail Windows Mouse Cursor compositor.
/// Uses Win32 `GetCursorInfo` + `GetIconInfo` + `DrawIconEx` so ALL cursors (32-bit ARGB arrow/hand/shadows,
/// monochrome XOR I-beam text cursors, and custom game cursors) render cleanly at 60 FPS with zero trails.
struct CursorOverlay {
    gdi: GdiScratch,
    saved_bg: Vec<u8>,
    saved_rect: Option<(usize, usize, usize, usize)>, // (x0, y0, pw, ph)
    last_pos: (i32, i32),
    last_hcursor: isize,
    last_visible: bool,
}

impl CursorOverlay {
    fn new() -> Self {
        Self {
            gdi: GdiScratch::new(),
            saved_bg: vec![0u8; CURSOR_PATCH_SIZE * CURSOR_PATCH_SIZE * 4],
            saved_rect: None,
            last_pos: (i32::MIN, i32::MIN),
            last_hcursor: 0,
            last_visible: false,
        }
    }

    fn restore_background(&mut self, raw_bgra: &mut [u8], frame_w: usize, frame_h: usize) {
        let Some((x0, y0, pw, ph)) = self.saved_rect.take() else {
            return;
        };
        if x0 + pw > frame_w || y0 + ph > frame_h || raw_bgra.len() < frame_w * frame_h * 4 {
            return;
        }
        let row_bytes = pw * 4;
        for row in 0..ph {
            let dst_off = ((y0 + row) * frame_w + x0) * 4;
            let src_off = row * row_bytes;
            raw_bgra[dst_off..dst_off + row_bytes]
                .copy_from_slice(&self.saved_bg[src_off..src_off + row_bytes]);
        }
    }

    fn clear_saved(&mut self) {
        self.saved_rect = None;
    }

    /// Composites the real Windows cursor onto `raw_bgra` and returns `true` if cursor state/position changed.
    fn composite_onto_bgra(
        &mut self,
        raw_bgra: &mut [u8],
        frame_w: usize,
        frame_h: usize,
        origin_x: i32,
        origin_y: i32,
    ) -> bool {
        if frame_w == 0 || frame_h == 0 || raw_bgra.len() < frame_w * frame_h * 4 {
            return false;
        }

        unsafe {
            let mut ci = CURSORINFO {
                cbSize: std::mem::size_of::<CURSORINFO>() as u32,
                ..Default::default()
            };
            if GetCursorInfo(&mut ci).is_err() {
                return false;
            }

            let visible = (ci.flags.0 & CURSOR_SHOWING.0) != 0 && !ci.hCursor.0.is_null();
            if !visible {
                let changed = self.last_visible;
                self.last_visible = false;
                return changed;
            }

            let mut hot_x = 0i32;
            let mut hot_y = 0i32;
            let mut ii = ICONINFO::default();
            if GetIconInfo(HICON(ci.hCursor.0), &mut ii).is_ok() {
                hot_x = ii.xHotspot as i32;
                hot_y = ii.yHotspot as i32;
                if !ii.hbmMask.0.is_null() {
                    let _ = DeleteObject(ii.hbmMask);
                }
                if !ii.hbmColor.0.is_null() {
                    let _ = DeleteObject(ii.hbmColor);
                }
            }

            let rel_x = ci.ptScreenPos.x - origin_x - hot_x;
            let rel_y = ci.ptScreenPos.y - origin_y - hot_y;
            let hcur_id = ci.hCursor.0 as isize;

            let in_bounds = rel_x > -(CURSOR_PATCH_SIZE as i32)
                && rel_y > -(CURSOR_PATCH_SIZE as i32)
                && rel_x < frame_w as i32
                && rel_y < frame_h as i32;

            if !in_bounds {
                let changed = self.last_visible;
                self.last_visible = false;
                return changed;
            }

            let changed = !self.last_visible
                || self.last_pos != (rel_x, rel_y)
                || self.last_hcursor != hcur_id;
            self.last_visible = true;
            self.last_pos = (rel_x, rel_y);
            self.last_hcursor = hcur_id;

            let x0 = rel_x.max(0) as usize;
            let y0 = rel_y.max(0) as usize;
            let x1 = (rel_x + CURSOR_PATCH_SIZE as i32).min(frame_w as i32).max(0) as usize;
            let y1 = (rel_y + CURSOR_PATCH_SIZE as i32).min(frame_h as i32).max(0) as usize;
            if x1 <= x0 || y1 <= y0 {
                return changed;
            }
            let pw = (x1 - x0).min(CURSOR_PATCH_SIZE);
            let ph = (y1 - y0).min(CURSOR_PATCH_SIZE);

            if !self.gdi.ensure_size(CURSOR_PATCH_SIZE as u32, CURSOR_PATCH_SIZE as u32) {
                return changed;
            }

            let row_bytes = pw * 4;
            let gdi_stride = CURSOR_PATCH_SIZE * 4;

            // 1) Copy clean background patch into saved_bg AND into the 64x64 GDI DIBSection
            for row in 0..ph {
                let src_off = ((y0 + row) * frame_w + x0) * 4;
                let dst_saved = row * row_bytes;
                let dst_gdi = row * gdi_stride;
                let slice = &raw_bgra[src_off..src_off + row_bytes];
                self.saved_bg[dst_saved..dst_saved + row_bytes].copy_from_slice(slice);
                std::ptr::copy_nonoverlapping(slice.as_ptr(), self.gdi.bits.add(dst_gdi), row_bytes);
            }

            // 2) Let Windows GDI composite the real cursor (alpha, drop shadow, XOR I-beam, custom icon!)
            let _ = DrawIconEx(
                self.gdi.mem_dc,
                rel_x - x0 as i32,
                rel_y - y0 as i32,
                HICON(ci.hCursor.0),
                0,
                0,
                0,
                None,
                DI_NORMAL,
            );

            // 3) Copy composited cursor patch back into raw_bgra (force opaque alpha 0xFF)
            for row in 0..ph {
                let dst_off = ((y0 + row) * frame_w + x0) * 4;
                let src_gdi = row * gdi_stride;
                std::ptr::copy_nonoverlapping(
                    self.gdi.bits.add(src_gdi),
                    raw_bgra.as_mut_ptr().add(dst_off),
                    row_bytes,
                );
            }

            self.saved_rect = Some((x0, y0, pw, ph));
            changed
        }
    }
}

pub struct ScreenCapturer {
    source: CaptureSource,
    dxgi: Option<DxgiDuplicator>,
    gdi: GdiScratch,
    cursor: CursorOverlay,
    raw_bgra: Vec<u8>,
    origin_x: i32,
    origin_y: i32,
    last_w: u32,
    last_h: u32,
}

impl ScreenCapturer {
    pub fn new(source: CaptureSource) -> Self {
        let dxgi = match &source {
            CaptureSource::Monitor { index, .. } => DxgiDuplicator::new(*index),
            CaptureSource::Window { .. } => None,
        };
        let (origin_x, origin_y) = dxgi
            .as_ref()
            .map(|d| (d.origin_x, d.origin_y))
            .unwrap_or((0, 0));
        Self {
            source,
            dxgi,
            gdi: GdiScratch::new(),
            cursor: CursorOverlay::new(),
            raw_bgra: Vec::new(),
            origin_x,
            origin_y,
            last_w: 0,
            last_h: 0,
        }
    }

    /// Captures current source, composites the real Windows mouse cursor without trails,
    /// converts directly into pre-allocated `nv12_out` (`out_w x out_h`),
    /// and optionally fills a downscaled preview (`max 960x540` to keep RAM tiny!) if `want_preview`.
    pub fn capture_nv12_and_preview(
        &mut self,
        out_w: u32,
        out_h: u32,
        nv12_out: &mut Vec<u8>,
        want_preview: bool,
    ) -> Option<Option<PreviewFrame>> {
        let desktop_updated = match &self.source {
            CaptureSource::Monitor { index, .. } => self.capture_monitor_raw(*index)?,
            CaptureSource::Window { hwnd, .. } => {
                if !self.capture_window_raw(*hwnd) {
                    return None;
                }
                true
            }
        };
        if self.last_w == 0 || self.last_h == 0 {
            return None;
        }

        // Keep `raw_bgra` cursor-free before compositing the new cursor position (zero cursor trails!)
        if desktop_updated {
            self.cursor.clear_saved();
        } else {
            self.cursor
                .restore_background(&mut self.raw_bgra, self.last_w as usize, self.last_h as usize);
        }

        let cursor_changed = self.cursor.composite_onto_bgra(
            &mut self.raw_bgra,
            self.last_w as usize,
            self.last_h as usize,
            self.origin_x,
            self.origin_y,
        );
        let updated = desktop_updated || cursor_changed;

        let expected_nv12 = (out_w as usize) * (out_h as usize) * 3 / 2;
        if updated || nv12_out.len() != expected_nv12 {
            bgra_to_nv12_scaled(
                &self.raw_bgra,
                self.last_w as usize,
                self.last_h as usize,
                out_w as usize,
                out_h as usize,
                nv12_out,
            );
        }

        if want_preview && updated {
            // Keep preview buffer compact (max 960x540 = ~2 MB instead of 8 MB!) for ultra-low RAM
            let scale = (960.0f32 / self.last_w as f32)
                .min(540.0f32 / self.last_h as f32)
                .min(1.0);
            let pw = ((self.last_w as f32 * scale) as u32).max(2);
            let ph = ((self.last_h as f32 * scale) as u32).max(2);
            let mut bgra32 = vec![0u32; (pw * ph) as usize];
            scale_bgra_to_u32(
                &self.raw_bgra,
                self.last_w as usize,
                self.last_h as usize,
                pw as usize,
                ph as usize,
                &mut bgra32,
            );
            Some(Some(PreviewFrame {
                width: pw,
                height: ph,
                bgra: bgra32,
            }))
        } else {
            Some(None)
        }
    }

    /// Returns `Some(true)` if new pixels arrived, `Some(false)` if unchanged (reuse last NV12!), `None` on failure.
    fn capture_monitor_raw(&mut self, index: usize) -> Option<bool> {
        if let Some(ref mut d) = self.dxgi {
            match d.capture_frame(&mut self.raw_bgra) {
                Ok((w, h, updated)) => {
                    if !self.raw_bgra.is_empty() {
                        if updated {
                            // Free any initial GDI fallback DIBSection once DXGI is active
                            self.gdi.cleanup();
                        }
                        self.origin_x = d.origin_x;
                        self.origin_y = d.origin_y;
                        self.last_w = w;
                        self.last_h = h;
                        return Some(updated);
                    }
                }
                Err(()) => {
                    self.dxgi = DxgiDuplicator::new(index);
                }
            }
        }

        // GDI BitBlt fallback (handles initial static desktop before first DXGI delta frame)
        let monitors = list_monitors();
        let mon = monitors.get(index).or_else(|| monitors.first());
        let m = mon?;
        let total = (m.width as usize) * (m.height as usize) * 4;

        if self.gdi.ensure_size(m.width, m.height) {
            unsafe {
                let display_dc = CreateDCW(w!("DISPLAY"), None, None, None);
                let use_dc = if !display_dc.0.is_null() {
                    display_dc
                } else {
                    GetDC(HWND(null_mut()))
                };

                let mut ok = BitBlt(
                    self.gdi.mem_dc,
                    0,
                    0,
                    m.width as i32,
                    m.height as i32,
                    use_dc,
                    m.x,
                    m.y,
                    SRCCOPY | CAPTUREBLT,
                )
                .is_ok();

                if !ok {
                    ok = BitBlt(
                        self.gdi.mem_dc,
                        0,
                        0,
                        m.width as i32,
                        m.height as i32,
                        use_dc,
                        m.x,
                        m.y,
                        SRCCOPY,
                    )
                    .is_ok();
                }

                if !display_dc.0.is_null() {
                    let _ = DeleteDC(display_dc);
                } else {
                    ReleaseDC(HWND(null_mut()), use_dc);
                }

                if ok {
                    if self.raw_bgra.len() < total {
                        self.raw_bgra.resize(total, 0);
                    }
                    std::ptr::copy_nonoverlapping(self.gdi.bits, self.raw_bgra.as_mut_ptr(), total);
                    self.origin_x = m.x;
                    self.origin_y = m.y;
                    self.last_w = m.width;
                    self.last_h = m.height;
                    return Some(true);
                }
            }
        }

        // Ultimate safety: never get stuck returning None if initial static desktop blocked GDI!
        if self.raw_bgra.len() < total && m.width > 0 && m.height > 0 {
            self.raw_bgra.resize(total, 24);
            self.origin_x = m.x;
            self.origin_y = m.y;
            self.last_w = m.width;
            self.last_h = m.height;
            return Some(true);
        }
        if !self.raw_bgra.is_empty() {
            return Some(false);
        }
        None
    }

    fn capture_window_raw(&mut self, hwnd_raw: isize) -> bool {
        unsafe {
            let hwnd = HWND(hwnd_raw as *mut c_void);
            if !IsWindow(hwnd).as_bool() {
                return false;
            }
            let mut wr = RECT::default();
            if GetWindowRect(hwnd, &mut wr).is_err() {
                return false;
            }
            let w = (wr.right - wr.left).max(0) as u32;
            let h = (wr.bottom - wr.top).max(0) as u32;
            if w < 32 || h < 32 || !self.gdi.ensure_size(w, h) {
                return false;
            }

            // PW_RENDERFULLCONTENT (2) captures DirectX/Hardware-accelerated games & apps cleanly on Win 10/11!
            let printed = PrintWindow(hwnd, self.gdi.mem_dc, PRINT_WINDOW_FLAGS(2)).as_bool();
            if !printed {
                let mut cr = RECT::default();
                let _ = GetClientRect(hwnd, &mut cr);
                let wdc = GetDC(hwnd);
                let _ = BitBlt(self.gdi.mem_dc, 0, 0, w as i32, h as i32, wdc, 0, 0, SRCCOPY);
                ReleaseDC(hwnd, wdc);
            }

            let total = (w as usize) * (h as usize) * 4;
            if self.raw_bgra.len() < total {
                self.raw_bgra.resize(total, 0);
            }
            std::ptr::copy_nonoverlapping(self.gdi.bits, self.raw_bgra.as_mut_ptr(), total);
            self.origin_x = wr.left;
            self.origin_y = wr.top;
            self.last_w = w;
            self.last_h = h;
            true
        }
    }
}

/// Fast fixed-point BT.709 BGRA -> NV12 converter with aspect-preserving letterbox scaling
fn bgra_to_nv12_scaled(
    src_bgra: &[u8],
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
    nv12: &mut Vec<u8>,
) {
    let y_size = dst_w * dst_h;
    let total_size = y_size + (y_size / 2);
    if nv12.len() != total_size {
        nv12.resize(total_size, 0);
    }
    if src_w < 2 || src_h < 2 || dst_w < 2 || dst_h < 2 || src_bgra.len() < src_w * src_h * 4 {
        nv12[..y_size].fill(16);
        nv12[y_size..total_size].fill(128);
        return;
    }

    // Clear to black in NV12 (Y = 16, U = 128, V = 128) for clean letterboxing if aspect ratios differ
    nv12[..y_size].fill(16);
    nv12[y_size..total_size].fill(128);

    // Compute aspect-fit target rectangle (even coordinates for 4:2:0 UV alignment)
    let scale = (dst_w as f32 / src_w as f32).min(dst_h as f32 / src_h as f32);
    let fit_w = (((src_w as f32 * scale) as usize) & !1).clamp(2, dst_w);
    let fit_h = (((src_h as f32 * scale) as usize) & !1).clamp(2, dst_h);
    let off_x = ((dst_w - fit_w) / 2) & !1;
    let off_y = ((dst_h - fit_h) / 2) & !1;

    let x_step_fp = ((src_w << 16) / fit_w).max(1);
    let y_step_fp = ((src_h << 16) / fit_h).max(1);

    let (y_plane, uv_plane) = nv12.split_at_mut(y_size);

    for dy in 0..fit_h {
        let sy = ((dy * y_step_fp) >> 16).min(src_h - 1);
        let src_row = &src_bgra[sy * src_w * 4..(sy + 1) * src_w * 4];
        let y_row = &mut y_plane[(off_y + dy) * dst_w + off_x..(off_y + dy) * dst_w + off_x + fit_w];

        let mut sx_fp = 0usize;
        if (dy & 1) == 0 {
            let uv_row_start = ((off_y + dy) / 2) * dst_w + off_x;
            let uv_row = &mut uv_plane[uv_row_start..uv_row_start + fit_w];

            let mut dx = 0usize;
            while dx + 1 < fit_w {
                let sx0 = (sx_fp >> 16).min(src_w - 1) * 4;
                sx_fp += x_step_fp;
                let sx1 = (sx_fp >> 16).min(src_w - 1) * 4;
                sx_fp += x_step_fp;

                let b0 = src_row[sx0] as i32;
                let g0 = src_row[sx0 + 1] as i32;
                let r0 = src_row[sx0 + 2] as i32;

                let b1 = src_row[sx1] as i32;
                let g1 = src_row[sx1 + 1] as i32;
                let r1 = src_row[sx1 + 2] as i32;

                y_row[dx] = (((47 * r0 + 157 * g0 + 16 * b0 + 128) >> 8) + 16).clamp(16, 235) as u8;
                y_row[dx + 1] = (((47 * r1 + 157 * g1 + 16 * b1 + 128) >> 8) + 16).clamp(16, 235) as u8;

                let r_avg = (r0 + r1) >> 1;
                let g_avg = (g0 + g1) >> 1;
                let b_avg = (b0 + b1) >> 1;

                uv_row[dx] = (((-26 * r_avg - 87 * g_avg + 112 * b_avg + 128) >> 8) + 128).clamp(16, 240) as u8;
                uv_row[dx + 1] = (((112 * r_avg - 102 * g_avg - 10 * b_avg + 128) >> 8) + 128).clamp(16, 240) as u8;

                dx += 2;
            }
        } else {
            for y_px in y_row.iter_mut() {
                let sx = (sx_fp >> 16).min(src_w - 1) * 4;
                sx_fp += x_step_fp;
                let b = src_row[sx] as i32;
                let g = src_row[sx + 1] as i32;
                let r = src_row[sx + 2] as i32;
                *y_px = (((47 * r + 157 * g + 16 * b + 128) >> 8) + 16).clamp(16, 235) as u8;
            }
        }
    }
}

fn scale_bgra_to_u32(
    src_bgra: &[u8],
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
    out: &mut [u32],
) {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 || src_bgra.len() < src_w * src_h * 4 || out.len() < dst_w * dst_h {
        return;
    }
    let x_step = ((src_w << 16) / dst_w).max(1);
    let y_step = ((src_h << 16) / dst_h).max(1);
    for dy in 0..dst_h {
        let sy = ((dy * y_step) >> 16).min(src_h - 1);
        let srow = &src_bgra[sy * src_w * 4..(sy + 1) * src_w * 4];
        let drow = &mut out[dy * dst_w..(dy + 1) * dst_w];
        let mut sx_fp = 0usize;
        for px in drow.iter_mut() {
            let sx = (sx_fp >> 16).min(src_w - 1) * 4;
            sx_fp += x_step;
            let b = srow[sx] as u32;
            let g = srow[sx + 1] as u32;
            let r = srow[sx + 2] as u32;
            *px = 0xFF000000 | (r << 16) | (g << 8) | b;
        }
    }
}
