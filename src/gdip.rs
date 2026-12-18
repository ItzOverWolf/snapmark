//! Thin wrapper over the GDI+ flat API: anti-aliased shapes and text drawn onto a GDI device context.
//! Colors are 0xAARRGGBB.

use std::ptr::null_mut;

use windows_sys::Win32::Graphics::Gdi::HDC;
use windows_sys::Win32::Graphics::GdiPlus as gp;

pub use gp::PointF;

use crate::util::{wide, Rect};

pub fn startup() -> usize {
    let input = gp::GdiplusStartupInput {
        GdiplusVersion: 1,
        DebugEventCallback: 0,
        SuppressBackgroundThread: 0,
        SuppressExternalCodecs: 1,
    };
    let mut token = 0usize;
    unsafe { gp::GdiplusStartup(&mut token, &input, null_mut()) };
    token
}

pub fn shutdown(token: usize) {
    if token != 0 {
        unsafe { gp::GdiplusShutdown(token) };
    }
}

pub fn pt(x: f32, y: f32) -> PointF {
    PointF { X: x, Y: y }
}

/// A GDI+ font; tries each family name in turn.
pub struct Font {
    fam: *mut gp::GpFontFamily,
    font: *mut gp::GpFont,
}

impl Font {
    pub fn new(families: &[&str], px: f32, bold: bool) -> Font {
        let style = if bold { gp::FontStyleBold } else { gp::FontStyleRegular };
        for name in families.iter().chain(["Segoe UI", "Arial"].iter()) {
            let w = wide(name);
            let mut fam = null_mut();
            unsafe {
                if gp::GdipCreateFontFamilyFromName(w.as_ptr(), null_mut(), &mut fam) == gp::Ok && !fam.is_null() {
                    let mut font = null_mut();
                    gp::GdipCreateFont(fam, px.max(1.0), style, gp::UnitPixel, &mut font);
                    return Font { fam, font };
                }
            }
        }
        Font { fam: null_mut(), font: null_mut() }
    }

    pub fn ok(&self) -> bool {
        !self.font.is_null()
    }
}

impl Drop for Font {
    fn drop(&mut self) {
        unsafe {
            if !self.font.is_null() {
                gp::GdipDeleteFont(self.font);
            }
            if !self.fam.is_null() {
                gp::GdipDeleteFontFamily(self.fam);
            }
        }
    }
}

/// A GDI+ drawing surface bound to an HDC. Dropping it flushes everything to the DC.
pub struct G {
    g: *mut gp::GpGraphics,
    fmt: *mut gp::GpStringFormat,
    fmt_center: *mut gp::GpStringFormat,
}

impl G {
    pub fn new(hdc: HDC) -> G {
        unsafe {
            let mut g = null_mut();
            gp::GdipCreateFromHDC(hdc, &mut g);
            if !g.is_null() {
                gp::GdipSetSmoothingMode(g, gp::SmoothingModeAntiAlias);
                gp::GdipSetPixelOffsetMode(g, gp::PixelOffsetModeHalf);
                gp::GdipSetTextRenderingHint(g, gp::TextRenderingHintAntiAlias);
            }
            let flags = gp::StringFormatFlagsNoWrap | gp::StringFormatFlagsMeasureTrailingSpaces | gp::StringFormatFlagsNoClip;
            let mut generic = null_mut();
            gp::GdipStringFormatGetGenericTypographic(&mut generic);
            let mut fmt = null_mut();
            let mut fmt_center = null_mut();
            if !generic.is_null() {
                gp::GdipCloneStringFormat(generic, &mut fmt);
                gp::GdipCloneStringFormat(generic, &mut fmt_center);
            } else {
                gp::GdipCreateStringFormat(0, 0, &mut fmt);
                gp::GdipCreateStringFormat(0, 0, &mut fmt_center);
            }
            gp::GdipSetStringFormatFlags(fmt, flags);
            gp::GdipSetStringFormatFlags(fmt_center, flags);
            gp::GdipSetStringFormatAlign(fmt_center, gp::StringAlignmentCenter);
            gp::GdipSetStringFormatLineAlign(fmt_center, gp::StringAlignmentCenter);
            G { g, fmt, fmt_center }
        }
    }

    pub fn ok(&self) -> bool {
        !self.g.is_null()
    }

    pub fn clip(&self, r: Rect) {
        unsafe { gp::GdipSetClipRectI(self.g, r.l, r.t, r.w(), r.h(), gp::CombineModeReplace) };
    }

    pub fn translate(&self, dx: f32, dy: f32) {
        unsafe { gp::GdipTranslateWorldTransform(self.g, dx, dy, gp::MatrixOrderPrepend) };
    }

    fn brush(c: u32) -> *mut gp::GpBrush {
        let mut b = null_mut();
        unsafe { gp::GdipCreateSolidFill(c, &mut b) };
        b as *mut gp::GpBrush
    }

    fn free_brush(b: *mut gp::GpBrush) {
        if !b.is_null() {
            unsafe { gp::GdipDeleteBrush(b) };
        }
    }

    fn pen(c: u32, width: f32, round: bool) -> *mut gp::GpPen {
        let mut p = null_mut();
        unsafe {
            gp::GdipCreatePen1(c, width, gp::UnitPixel, &mut p);
            if round && !p.is_null() {
                gp::GdipSetPenLineCap197819(p, gp::LineCapRound, gp::LineCapRound, gp::DashCapRound);
                gp::GdipSetPenLineJoin(p, gp::LineJoinRound);
            }
        }
        p
    }

    fn free_pen(p: *mut gp::GpPen) {
        if !p.is_null() {
            unsafe { gp::GdipDeletePen(p) };
        }
    }

    fn round_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> *mut gp::GpPath {
        let mut path = null_mut();
        unsafe {
            gp::GdipCreatePath(gp::FillModeAlternate, &mut path);
            let r = r.min(w / 2.0).min(h / 2.0);
            if r <= 0.5 {
                gp::GdipAddPathRectangle(path, x, y, w, h);
            } else {
                let d = r * 2.0;
                gp::GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
                gp::GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
                gp::GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
                gp::GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
                gp::GdipClosePathFigure(path);
            }
        }
        path
    }

    pub fn fill_rect(&self, c: u32, x: f32, y: f32, w: f32, h: f32) {
        let b = Self::brush(c);
        unsafe { gp::GdipFillRectangle(self.g, b, x, y, w, h) };
        Self::free_brush(b);
    }

    pub fn fill_round(&self, c: u32, x: f32, y: f32, w: f32, h: f32, r: f32) {
        let b = Self::brush(c);
        let p = Self::round_path(x, y, w, h, r);
        unsafe {
            gp::GdipFillPath(self.g, b, p);
            gp::GdipDeletePath(p);
        }
        Self::free_brush(b);
    }

    pub fn stroke_round(&self, c: u32, width: f32, x: f32, y: f32, w: f32, h: f32, r: f32) {
        let pen = Self::pen(c, width, false);
        let p = Self::round_path(x, y, w, h, r);
        unsafe {
            gp::GdipDrawPath(self.g, pen, p);
            gp::GdipDeletePath(p);
        }
        Self::free_pen(pen);
    }

    pub fn line(&self, c: u32, width: f32, x1: f32, y1: f32, x2: f32, y2: f32) {
        let pen = Self::pen(c, width, true);
        unsafe { gp::GdipDrawLine(self.g, pen, x1, y1, x2, y2) };
        Self::free_pen(pen);
    }

    /// A crisp 1px line (no round caps), for UI hairlines.
    pub fn hairline(&self, c: u32, x1: f32, y1: f32, x2: f32, y2: f32) {
        let pen = Self::pen(c, 1.0, false);
        unsafe { gp::GdipDrawLine(self.g, pen, x1, y1, x2, y2) };
        Self::free_pen(pen);
    }

    pub fn polyline(&self, c: u32, width: f32, pts: &[PointF]) {
        if pts.len() < 2 {
            return;
        }
        let pen = Self::pen(c, width, true);
        unsafe { gp::GdipDrawLines(self.g, pen, pts.as_ptr(), pts.len() as i32) };
        Self::free_pen(pen);
    }

    pub fn rect(&self, c: u32, width: f32, x: f32, y: f32, w: f32, h: f32) {
        let pen = Self::pen(c, width, true);
        unsafe { gp::GdipDrawRectangle(self.g, pen, x, y, w, h) };
        Self::free_pen(pen);
    }

    /// Rectangle outline with square corners, for UI frames.
    pub fn frame(&self, c: u32, width: f32, x: f32, y: f32, w: f32, h: f32) {
        let pen = Self::pen(c, width, false);
        unsafe { gp::GdipDrawRectangle(self.g, pen, x, y, w, h) };
        Self::free_pen(pen);
    }

    pub fn dashed_rect(&self, c: u32, x: f32, y: f32, w: f32, h: f32) {
        let pen = Self::pen(c, 1.0, false);
        unsafe {
            gp::GdipSetPenDashStyle(pen, gp::DashStyleDash);
            gp::GdipDrawRectangle(self.g, pen, x, y, w, h);
        }
        Self::free_pen(pen);
    }

    pub fn ellipse(&self, c: u32, width: f32, x: f32, y: f32, w: f32, h: f32) {
        let pen = Self::pen(c, width, true);
        unsafe { gp::GdipDrawEllipse(self.g, pen, x, y, w, h) };
        Self::free_pen(pen);
    }

    pub fn fill_ellipse(&self, c: u32, x: f32, y: f32, w: f32, h: f32) {
        let b = Self::brush(c);
        unsafe { gp::GdipFillEllipse(self.g, b, x, y, w, h) };
        Self::free_brush(b);
    }

    pub fn fill_polygon(&self, c: u32, pts: &[PointF]) {
        let b = Self::brush(c);
        unsafe { gp::GdipFillPolygon(self.g, b, pts.as_ptr(), pts.len() as i32, gp::FillModeWinding) };
        Self::free_brush(b);
    }

    /// Draws one line of text with its top-left corner at (x, y).
    pub fn text(&self, s: &str, font: &Font, c: u32, x: f32, y: f32) {
        if s.is_empty() || !font.ok() {
            return;
        }
        let w: Vec<u16> = s.encode_utf16().collect();
        let b = Self::brush(c);
        let layout = gp::RectF { X: x, Y: y, Width: 0.0, Height: 0.0 };
        unsafe { gp::GdipDrawString(self.g, w.as_ptr(), w.len() as i32, font.font, &layout, self.fmt, b) };
        Self::free_brush(b);
    }

    /// Draws text centered in a box.
    pub fn text_center(&self, s: &str, font: &Font, c: u32, x: f32, y: f32, w: f32, h: f32) {
        if s.is_empty() || !font.ok() {
            return;
        }
        let ws: Vec<u16> = s.encode_utf16().collect();
        let b = Self::brush(c);
        let layout = gp::RectF { X: x, Y: y, Width: w, Height: h };
        unsafe { gp::GdipDrawString(self.g, ws.as_ptr(), ws.len() as i32, font.font, &layout, self.fmt_center, b) };
        Self::free_brush(b);
    }

    /// Width and height of one line of text.
    pub fn measure(&self, s: &str, font: &Font) -> (f32, f32) {
        if !font.ok() {
            return (0.0, 0.0);
        }
        let h = self.font_height(font);
        if s.is_empty() {
            return (0.0, h);
        }
        let w: Vec<u16> = s.encode_utf16().collect();
        let layout = gp::RectF { X: 0.0, Y: 0.0, Width: 100000.0, Height: 100000.0 };
        let mut bb = gp::RectF { X: 0.0, Y: 0.0, Width: 0.0, Height: 0.0 };
        unsafe {
            gp::GdipMeasureString(self.g, w.as_ptr(), w.len() as i32, font.font, &layout, self.fmt, &mut bb, null_mut(), null_mut())
        };
        (bb.Width, bb.Height.max(h))
    }

    pub fn font_height(&self, font: &Font) -> f32 {
        let mut h = 0.0f32;
        if font.ok() {
            unsafe { gp::GdipGetFontHeight(font.font, self.g, &mut h) };
        }
        h
    }
}

impl Drop for G {
    fn drop(&mut self) {
        unsafe {
            if !self.fmt.is_null() {
                gp::GdipDeleteStringFormat(self.fmt);
            }
            if !self.fmt_center.is_null() {
                gp::GdipDeleteStringFormat(self.fmt_center);
            }
            if !self.g.is_null() {
                gp::GdipFlush(self.g, gp::FlushIntentionSync);
                gp::GdipDeleteGraphics(self.g);
            }
        }
    }
}
