//! Screen capture into 32-bit DIB sections, plus the monitor and window layout
//! used for click-to-select-a-window.

use std::mem::{size_of, zeroed};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::{from_wide, Rect};

/// A top-down 32bpp bitmap selected into its own memory DC. Pixels are BGRX.
pub struct Dib {
    pub hdc: HDC,
    hbm: HBITMAP,
    old: HGDIOBJ,
    pub bits: *mut u8,
    pub w: i32,
    pub h: i32,
}

impl Dib {
    pub fn new(w: i32, h: i32) -> Option<Dib> {
        if w <= 0 || h <= 0 {
            return None;
        }
        unsafe {
            let mut bmi: BITMAPINFO = zeroed();
            bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = w;
            bmi.bmiHeader.biHeight = -h;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB;
            let screen = GetDC(null_mut());
            let hdc = CreateCompatibleDC(screen);
            ReleaseDC(null_mut(), screen);
            if hdc.is_null() {
                return None;
            }
            let mut bits = null_mut();
            let hbm = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if hbm.is_null() || bits.is_null() {
                DeleteDC(hdc);
                return None;
            }
            let old = SelectObject(hdc, hbm);
            Some(Dib { hdc, hbm, old, bits: bits as *mut u8, w, h })
        }
    }

    pub fn len(&self) -> usize {
        self.w as usize * self.h as usize * 4
    }

    pub fn data(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.bits, self.len()) }
    }

    pub fn data_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, self.len()) }
    }

    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.w, self.h)
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.hdc, self.old);
            DeleteObject(self.hbm);
            DeleteDC(self.hdc);
        }
    }
}

/// The bounding box of all monitors, in physical pixels.
pub fn virtual_rect() -> Rect {
    unsafe {
        Rect::xywh(
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

/// Copies a part of the screen into a new bitmap.
pub fn capture(r: Rect) -> Option<Dib> {
    let dib = Dib::new(r.w(), r.h())?;
    unsafe {
        let screen = GetDC(null_mut());
        BitBlt(dib.hdc, 0, 0, r.w(), r.h(), screen, r.l, r.t, SRCCOPY | CAPTUREBLT);
        ReleaseDC(null_mut(), screen);
        GdiFlush();
    }
    Some(dib)
}

#[derive(Clone, Copy, Debug)]
pub struct Mon {
    pub rect: Rect,
    pub dpi: u32,
}

unsafe extern "system" fn enum_mon(hm: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
    let v = &mut *(lp as *mut Vec<Mon>);
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(hm, &mut mi) != 0 {
        let (mut dx, mut dy) = (96u32, 96u32);
        if GetDpiForMonitor(hm, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) != 0 {
            dx = 96;
        }
        v.push(Mon { rect: Rect::from_win(&mi.rcMonitor), dpi: dx.max(96) });
    }
    1
}

/// All monitors, in screen coordinates.
pub fn monitors() -> Vec<Mon> {
    let mut v: Vec<Mon> = Vec::new();
    unsafe { EnumDisplayMonitors(null_mut(), null_mut(), Some(enum_mon), &mut v as *mut _ as LPARAM) };
    if v.is_empty() {
        v.push(Mon { rect: virtual_rect(), dpi: 96 });
    }
    v
}

pub fn cursor_pos() -> (i32, i32) {
    let mut p = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut p) };
    (p.x, p.y)
}

unsafe extern "system" fn enum_win(h: HWND, lp: LPARAM) -> BOOL {
    let v = &mut *(lp as *mut Vec<Rect>);
    if IsWindowVisible(h) == 0 || IsIconic(h) != 0 {
        return 1;
    }
    let mut cloaked: u32 = 0;
    DwmGetWindowAttribute(h, DWMWA_CLOAKED as u32, &mut cloaked as *mut u32 as *mut _, 4);
    if cloaked != 0 {
        return 1;
    }
    let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
    // Click-through overlays (game/GPU overlays, notification layers) are not real targets.
    if ex & WS_EX_TRANSPARENT != 0 {
        return 1;
    }
    let mut cls = [0u16; 64];
    GetClassNameW(h, cls.as_mut_ptr(), cls.len() as i32);
    let cls = from_wide(&cls);
    if cls == "Progman" || cls == "WorkerW" || cls == "SnapmarkOverlay" {
        return 1;
    }
    let mut r: RECT = zeroed();
    if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS as u32, &mut r as *mut RECT as *mut _, size_of::<RECT>() as u32) != 0 {
        GetWindowRect(h, &mut r);
    }
    let r = Rect::from_win(&r);
    if r.w() >= 8 && r.h() >= 8 {
        v.push(r);
    }
    1
}

/// Visible top-level windows, topmost first, in screen coordinates.
pub fn window_rects() -> Vec<Rect> {
    let mut v: Vec<Rect> = Vec::new();
    unsafe { EnumWindows(Some(enum_win), &mut v as *mut _ as LPARAM) };
    v
}
