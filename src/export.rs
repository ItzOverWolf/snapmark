//! Turning a finished screenshot into a PNG file or clipboard data.

use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{GlobalFree, HWND, SYSTEMTIME};
use windows_sys::Win32::Graphics::Gdi::{BITMAPINFOHEADER, BI_RGB};
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::System::Ole::CF_DIB;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Threading::Sleep;
use windows_sys::Win32::UI::Controls::Dialogs::*;

use crate::capture::Dib;
use crate::util::{from_wide, wide};

/// Finished screenshot pixels: top-down BGRA with alpha forced to 255.
pub struct Image {
    pub w: u32,
    pub h: u32,
    pub bgra: Vec<u8>,
}

impl Image {
    pub fn from_dib(d: &Dib) -> Image {
        let mut bgra = d.data().to_vec();
        for px in bgra.chunks_exact_mut(4) {
            px[3] = 255;
        }
        Image { w: d.w as u32, h: d.h as u32, bgra }
    }

    pub fn encode_png(&self, fast: bool) -> Vec<u8> {
        let mut rgb = Vec::with_capacity(self.w as usize * self.h as usize * 3);
        for px in self.bgra.chunks_exact(4) {
            rgb.extend_from_slice(&[px[2], px[1], px[0]]);
        }
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, self.w, self.h);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            enc.set_compression(if fast { png::Compression::Fast } else { png::Compression::Default });
            if let Ok(mut w) = enc.write_header() {
                let _ = w.write_image_data(&rgb);
            }
        }
        out
    }
}

unsafe fn global_copy(data: &[u8]) -> *mut core::ffi::c_void {
    let h = GlobalAlloc(GMEM_MOVEABLE, data.len());
    if h.is_null() {
        return null_mut();
    }
    let p = GlobalLock(h) as *mut u8;
    if p.is_null() {
        GlobalFree(h);
        return null_mut();
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
    GlobalUnlock(h);
    h
}

/// Puts the image on the clipboard as a DIB (what every app understands) and as PNG.
pub fn copy_to_clipboard(owner: HWND, img: &Image) -> bool {
    let (w, h) = (img.w as usize, img.h as usize);
    let mut dib = Vec::with_capacity(size_of::<BITMAPINFOHEADER>() + w * h * 4);
    let hdr = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w as i32,
        biHeight: h as i32,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        biSizeImage: (w * h * 4) as u32,
        biXPelsPerMeter: 0,
        biYPelsPerMeter: 0,
        biClrUsed: 0,
        biClrImportant: 0,
    };
    let hdr_bytes =
        unsafe { std::slice::from_raw_parts(&hdr as *const BITMAPINFOHEADER as *const u8, size_of::<BITMAPINFOHEADER>()) };
    dib.extend_from_slice(hdr_bytes);
    for y in (0..h).rev() {
        dib.extend_from_slice(&img.bgra[y * w * 4..(y + 1) * w * 4]);
    }
    let png = img.encode_png(true);
    unsafe {
        let mut opened = false;
        for _ in 0..20 {
            if OpenClipboard(owner) != 0 {
                opened = true;
                break;
            }
            Sleep(15);
        }
        if !opened {
            return false;
        }
        EmptyClipboard();
        let hd = global_copy(&dib);
        let ok = !hd.is_null() && !SetClipboardData(CF_DIB as u32, hd).is_null();
        if !ok && !hd.is_null() {
            GlobalFree(hd);
        }
        let fmt = RegisterClipboardFormatW(wide("PNG").as_ptr());
        if fmt != 0 && !png.is_empty() {
            let hp = global_copy(&png);
            if !hp.is_null() && SetClipboardData(fmt, hp).is_null() {
                GlobalFree(hp);
            }
        }
        CloseClipboard();
        ok
    }
}

/// Plain text from the clipboard, if any (used when pasting into the text tool).
pub fn clipboard_text(owner: HWND) -> Option<String> {
    unsafe {
        if OpenClipboard(owner) == 0 {
            return None;
        }
        let h = GetClipboardData(13); // CF_UNICODETEXT
        let mut out = None;
        if !h.is_null() {
            let p = GlobalLock(h) as *const u16;
            if !p.is_null() {
                let mut n = 0;
                while *p.add(n) != 0 && n < 100_000 {
                    n += 1;
                }
                out = Some(String::from_utf16_lossy(std::slice::from_raw_parts(p, n)));
                GlobalUnlock(h);
            }
        }
        CloseClipboard();
        out
    }
}

pub fn timestamp_name() -> String {
    let mut t: SYSTEMTIME = unsafe { zeroed() };
    unsafe { GetLocalTime(&mut t) };
    format!(
        "Screenshot {:04}-{:02}-{:02} {:02}{:02}{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

/// A file name in `dir` that does not exist yet.
pub fn unique_path(dir: &Path) -> PathBuf {
    let base = timestamp_name();
    let mut p = dir.join(format!("{}.png", base));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{} ({}).png", base, n));
        n += 1;
    }
    p
}

pub fn save_png(path: &Path, img: &Image) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, img.encode_png(false))
}

/// The standard Windows "Save as" dialog. Returns the chosen path with a .png extension.
pub fn save_as_dialog(owner: HWND, dir: &str) -> Option<PathBuf> {
    let mut file = [0u16; 1024];
    let name = wide(&format!("{}.png", timestamp_name()));
    file[..name.len()].copy_from_slice(&name);
    let filter: Vec<u16> = "PNG image (*.png)\0*.png\0\0".encode_utf16().collect();
    let initial = wide(dir);
    let title = wide("Save screenshot");
    let def_ext = wide("png");
    unsafe {
        let mut ofn: OPENFILENAMEW = zeroed();
        ofn.lStructSize = size_of::<OPENFILENAMEW>() as u32;
        ofn.hwndOwner = owner;
        ofn.lpstrFilter = filter.as_ptr();
        ofn.nFilterIndex = 1;
        ofn.lpstrFile = file.as_mut_ptr();
        ofn.nMaxFile = file.len() as u32;
        ofn.lpstrInitialDir = initial.as_ptr();
        ofn.lpstrTitle = title.as_ptr();
        ofn.lpstrDefExt = def_ext.as_ptr();
        ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_EXPLORER;
        if GetSaveFileNameW(&mut ofn) == 0 {
            return None;
        }
    }
    let mut p = PathBuf::from(from_wide(&file));
    if p.extension().map(|e| !e.eq_ignore_ascii_case("png")).unwrap_or(true) {
        p.set_extension("png");
    }
    Some(p)
}
