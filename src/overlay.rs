//! The capture overlay: a borderless, topmost window over every monitor that shows the frozen
//! screenshot dimmed. Drag to select an area (or click a window), then draw on it, copy or save.

use std::cell::{Cell, RefCell};
use std::mem::zeroed;
use std::ptr::null_mut;

use windows_sys::core::PCWSTR;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemServices::MK_SHIFT;
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::capture::{self, Dib, Mon};
use crate::config::{Act, Config, Hotkey};
use crate::export::{self, Image};
use crate::gdip::{pt, Font, PointF, G};
use crate::util::*;

const CLASS: &str = "SnapmarkOverlay";
const WM_CLOSE_OVERLAY: u32 = WM_APP + 10;
const TIMER_CARET: usize = 1;
const TIMER_TOAST: usize = 2;

const ACCENT: u32 = 0xFF3D8BFD;
const PANEL: u32 = 0xF21C1D21;
const PANEL_EDGE: u32 = 0x2EFFFFFF;
const ICON: u32 = 0xFFEDEEF0;
const ICON_DIM: u32 = 0x50EDEEF0;
const HOVER: u32 = 0x24FFFFFF;
const LABEL_BG: u32 = 0xE81C1D21;
const ICON_FONTS: &[&str] = &["Segoe Fluent Icons", "Segoe MDL2 Assets"];

pub const PALETTE: [u32; 12] = [
    0xFFFF3B30, 0xFFFF9500, 0xFFFFCC00, 0xFF34C759, 0xFF30B0C7, 0xFF0A84FF, 0xFF5E5CE6, 0xFFBF5AF2, 0xFFFF2D55,
    0xFFFFFFFF, 0xFF8E8E93, 0xFF000000,
];
const SIZES: [i32; 5] = [2, 3, 5, 8, 12];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Select,
    Pen,
    Line,
    Arrow,
    Rect,
    Ellipse,
    Marker,
    Text,
    Pixelate,
}

#[derive(Clone)]
enum Shape {
    Pen(Vec<PointF>),
    Marker(Vec<PointF>),
    Line(PointF, PointF),
    Arrow(PointF, PointF),
    Rect(PointF, PointF),
    Ellipse(PointF, PointF),
    Pixelate(PointF, PointF),
    Text { x: f32, y: f32, text: String, px: f32 },
}

#[derive(Clone)]
struct Annot {
    shape: Shape,
    color: u32,
    width: f32,
}

impl Annot {
    fn is_meaningful(&self) -> bool {
        let far = |p: &PointF, q: &PointF| (q.X - p.X).abs() >= 3.0 || (q.Y - p.Y).abs() >= 3.0;
        let area = |p: &PointF, q: &PointF| (q.X - p.X).abs() >= 3.0 && (q.Y - p.Y).abs() >= 3.0;
        match &self.shape {
            Shape::Pen(_) | Shape::Marker(_) => true,
            Shape::Line(p, q) | Shape::Arrow(p, q) => far(p, q),
            Shape::Rect(p, q) | Shape::Ellipse(p, q) | Shape::Pixelate(p, q) => area(p, q),
            Shape::Text { text, .. } => !text.trim().is_empty(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Btn {
    Tool(Tool),
    Color,
    Undo,
    Redo,
    SaveAs,
    Save,
    Copy,
    Close,
    Swatch(usize),
    Size(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Selecting,
    Editing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Handle {
    N,
    S,
    E,
    W,
    NE,
    NW,
    SE,
    SW,
    Move,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Drag {
    None,
    Creating { x0: i32, y0: i32, moved: bool, prev: Rect },
    Moving { dx: i32, dy: i32 },
    Resizing { h: Handle, orig: Rect, x0: i32, y0: i32 },
    Drawing,
}

struct TextEdit {
    x: f32,
    y: f32,
    text: String,
}

struct Layout {
    tools: Rect,
    actions: Rect,
    palette: Option<Rect>,
    buttons: Vec<(Btn, Rect)>,
    seps: Vec<Rect>,
    tools_right: bool,
    actions_below: bool,
}

/// What the overlay produced, handed to the app once the window is gone.
pub struct Outcome {
    pub action: Option<(Act, Image)>,
    pub color: u32,
    pub size: i32,
}

thread_local! {
    static OUTCOME: RefCell<Option<Outcome>> = const { RefCell::new(None) };
    static ATTACHED: Cell<bool> = const { Cell::new(false) };
}

pub fn take_outcome() -> Option<Outcome> {
    OUTCOME.with(|o| o.borrow_mut().take())
}

pub struct Overlay {
    hwnd: HWND,
    main: HWND,
    origin: (i32, i32),
    shot: Dib,
    dim: Dib,
    back: Dib,
    mons: Vec<Mon>,
    wins: Vec<Rect>,
    cfg: Config,
    phase: Phase,
    sel: Rect,
    hover: Option<Rect>,
    tool: Tool,
    color: u32,
    size: i32,
    annots: Vec<Annot>,
    redo: Vec<Annot>,
    cur: Option<Annot>,
    drag: Drag,
    text: Option<TextEdit>,
    surrogate: Option<u16>,
    caret_on: bool,
    palette: bool,
    mouse: (i32, i32),
    hot: Option<Btn>,
    toast: Option<String>,
    last_dirty: Rect,
    scale: f32,
    closing: bool,
}

/// Darkens every pixel to ~44% for the area outside the selection.
fn darken(src: &[u8], dst: &mut [u8]) {
    for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
        let px = u32::from_le_bytes([s[0], s[1], s[2], s[3]]);
        let v = ((px >> 1) & 0x7F7F_7F7F) - ((px >> 4) & 0x0F0F_0F0F);
        d.copy_from_slice(&v.to_le_bytes());
    }
}

fn snap45(a: PointF, b: PointF) -> PointF {
    let (dx, dy) = (b.X - a.X, b.Y - a.Y);
    let len = (dx * dx + dy * dy).sqrt();
    let step = std::f32::consts::FRAC_PI_4;
    let ang = (dy.atan2(dx) / step).round() * step;
    pt(a.X + len * ang.cos(), a.Y + len * ang.sin())
}

fn square(a: PointF, b: PointF) -> PointF {
    let (dx, dy) = (b.X - a.X, b.Y - a.Y);
    let d = dx.abs().max(dy.abs());
    pt(a.X + d * dx.signum(), a.Y + d * dy.signum())
}

fn arrow_geom(a: PointF, b: PointF, w: f32) -> (PointF, [PointF; 3]) {
    let (dx, dy) = (b.X - a.X, b.Y - a.Y);
    let len = (dx * dx + dy * dy).sqrt().max(0.001);
    let (ux, uy) = (dx / len, dy / len);
    let hl = (w * 3.0 + 10.0).min(len);
    let hw = hl * 0.5;
    let base = pt(b.X - ux * hl, b.Y - uy * hl);
    let left = pt(base.X - uy * hw, base.Y + ux * hw);
    let right = pt(base.X + uy * hw, base.Y - ux * hw);
    let end = pt(b.X - ux * hl * 0.7, b.Y - uy * hl * 0.7);
    (end, [b, left, right])
}

fn draw_shape(g: &G, a: &Annot) {
    let (c, w) = (a.color, a.width);
    match &a.shape {
        Shape::Pen(pts) | Shape::Marker(pts) => {
            let c = if matches!(a.shape, Shape::Marker(_)) { (c & 0x00FF_FFFF) | 0x6E00_0000 } else { c };
            if pts.len() == 1 {
                g.fill_ellipse(c, pts[0].X - w / 2.0, pts[0].Y - w / 2.0, w, w);
            } else {
                g.polyline(c, w, pts);
            }
        }
        Shape::Line(p, q) => g.line(c, w, p.X, p.Y, q.X, q.Y),
        Shape::Arrow(p, q) => {
            let (end, head) = arrow_geom(*p, *q, w);
            g.line(c, w, p.X, p.Y, end.X, end.Y);
            g.fill_polygon(c, &head);
        }
        Shape::Rect(p, q) => g.rect(c, w, p.X.min(q.X), p.Y.min(q.Y), (q.X - p.X).abs(), (q.Y - p.Y).abs()),
        Shape::Ellipse(p, q) => g.ellipse(c, w, p.X.min(q.X), p.Y.min(q.Y), (q.X - p.X).abs(), (q.Y - p.Y).abs()),
        Shape::Pixelate(..) => {}
        Shape::Text { x, y, text, px } => {
            let f = Font::new(&["Segoe UI"], *px, true);
            let lh = g.font_height(&f);
            for (i, line) in text.split('\n').enumerate() {
                g.text(line, &f, c, *x, *y + i as f32 * lh);
            }
        }
    }
}

/// Replaces `r` (clipped to `clip`) with blocks of their average color. Blocks are anchored
/// at the rectangle's corner so partial repaints line up.
fn pixelate(dib: &Dib, r: Rect, clip: Rect, block: i32) {
    let area = r.intersect(clip).intersect(dib.bounds());
    if area.is_empty() || block < 1 {
        return;
    }
    let w = dib.w as usize;
    let px = unsafe { std::slice::from_raw_parts_mut(dib.bits, dib.len()) };
    let mut by = r.t + ((area.t - r.t) / block) * block;
    while by < area.b {
        let mut bx = r.l + ((area.l - r.l) / block) * block;
        while bx < area.r {
            let cell = Rect::new(bx, by, bx + block, by + block).intersect(area);
            if !cell.is_empty() {
                let (mut sb, mut sg, mut sr, mut n) = (0u32, 0u32, 0u32, 0u32);
                for y in cell.t..cell.b {
                    for x in cell.l..cell.r {
                        let i = (y as usize * w + x as usize) * 4;
                        sb += px[i] as u32;
                        sg += px[i + 1] as u32;
                        sr += px[i + 2] as u32;
                        n += 1;
                    }
                }
                let (b, g, rr) = ((sb / n) as u8, (sg / n) as u8, (sr / n) as u8);
                for y in cell.t..cell.b {
                    for x in cell.l..cell.r {
                        let i = (y as usize * w + x as usize) * 4;
                        px[i] = b;
                        px[i + 1] = g;
                        px[i + 2] = rr;
                        px[i + 3] = 255;
                    }
                }
            }
            bx += block;
        }
        by += block;
    }
}

/// Draws annotations onto `dib`. Coordinates are overlay coordinates shifted by (ox, oy).
fn render_annots(dib: &Dib, list: &[&Annot], ox: f32, oy: f32, clip: Rect) {
    let mk = || {
        let g = G::new(dib.hdc);
        g.clip(clip);
        if ox != 0.0 || oy != 0.0 {
            g.translate(-ox, -oy);
        }
        g
    };
    let mut g = mk();
    for a in list {
        if let Shape::Pixelate(p, q) = &a.shape {
            drop(g);
            unsafe { GdiFlush() };
            let r = Rect::from_points(p.X.round() as i32, p.Y.round() as i32, q.X.round() as i32, q.Y.round() as i32)
                .offset(-ox as i32, -oy as i32);
            pixelate(dib, r, clip, a.width.round().max(2.0) as i32);
            g = mk();
        } else {
            draw_shape(&g, a);
        }
    }
}

fn register_class() {
    thread_local!(static DONE: Cell<bool> = const { Cell::new(false) });
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    unsafe {
        let cls = wide(CLASS);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: GetModuleHandleW(null_mut()),
            hIcon: null_mut(),
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null_mut(),
            lpszClassName: cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc);
    }
}

fn force_foreground(hwnd: HWND) {
    unsafe {
        SetForegroundWindow(hwnd);
        if GetForegroundWindow() != hwnd {
            let fg = GetForegroundWindow();
            let fg_thread = GetWindowThreadProcessId(fg, null_mut());
            let me = GetCurrentThreadId();
            if fg_thread != 0 && fg_thread != me {
                AttachThreadInput(me, fg_thread, 1);
                SetForegroundWindow(hwnd);
                AttachThreadInput(me, fg_thread, 0);
            }
        }
        SetFocus(hwnd);
    }
}

/// Captures the screen and shows the overlay. Returns its window, or null if capture failed.
pub fn open(main: HWND, cfg: &Config) -> HWND {
    let Some(ov) = Overlay::build(main, cfg) else { return null_mut() };
    register_class();
    unsafe {
        let vr = Rect::xywh(ov.origin.0, ov.origin.1, ov.back.w, ov.back.h);
        let cls = wide(CLASS);
        let title = wide("Snapmark");
        let p = Box::into_raw(ov);
        ATTACHED.with(|a| a.set(false));
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            cls.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            vr.l,
            vr.t,
            vr.w(),
            vr.h(),
            null_mut(),
            null_mut(),
            GetModuleHandleW(null_mut()),
            p as *const _,
        );
        if hwnd.is_null() {
            if !ATTACHED.with(|a| a.get()) {
                drop(Box::from_raw(p));
            }
            return null_mut();
        }
        let off: BOOL = 1;
        DwmSetWindowAttribute(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED as u32, &off as *const BOOL as *const _, 4);
        (*p).render((*p).back.bounds());
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
        force_foreground(hwnd);
        hwnd
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lp as *const CREATESTRUCTW);
        let p = cs.lpCreateParams as *mut Overlay;
        (*p).hwnd = hwnd;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, p as isize);
        ATTACHED.with(|a| a.set(true));
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Overlay;
    if p.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    match msg {
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let ov = Box::from_raw(p);
            let main = ov.main;
            OUTCOME.with(|o| {
                let mut o = o.borrow_mut();
                if o.is_none() {
                    *o = Some(Outcome { action: None, color: ov.color, size: ov.size });
                }
            });
            drop(ov);
            PostMessageW(main, crate::app::WM_OVERLAY_DONE, 0, 0);
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        WM_CLOSE_OVERLAY => {
            DestroyWindow(hwnd);
            return 0;
        }
        _ => {}
    }
    let ov = &mut *p;
    match ov.handle(msg, wp, lp) {
        Some(r) => r,
        None => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn load_cursor(id: PCWSTR) -> HCURSOR {
    unsafe { LoadCursorW(null_mut(), id) }
}

fn key_down(vk: u16) -> bool {
    unsafe { GetKeyState(vk as i32) < 0 }
}

impl Overlay {
    fn build(main: HWND, cfg: &Config) -> Option<Box<Overlay>> {
        let vr = capture::virtual_rect();
        let shot = capture::capture(vr)?;
        let mut dim = Dib::new(vr.w(), vr.h())?;
        let back = Dib::new(vr.w(), vr.h())?;
        darken(shot.data(), dim.data_mut());
        let bounds = Rect::new(0, 0, vr.w(), vr.h());
        let mons: Vec<Mon> =
            capture::monitors().into_iter().map(|m| Mon { rect: m.rect.offset(-vr.l, -vr.t), dpi: m.dpi }).collect();
        let wins: Vec<Rect> = capture::window_rects()
            .into_iter()
            .map(|r| r.offset(-vr.l, -vr.t).intersect(bounds))
            .filter(|r| !r.is_empty())
            .collect();
        let (cx, cy) = capture::cursor_pos();
        let mut ov = Box::new(Overlay {
            hwnd: null_mut(),
            main,
            origin: (vr.l, vr.t),
            shot,
            dim,
            back,
            mons,
            wins,
            cfg: cfg.clone(),
            phase: Phase::Selecting,
            sel: Rect::default(),
            hover: None,
            tool: Tool::Select,
            color: cfg.color,
            size: cfg.size.clamp(1, 30),
            annots: Vec::new(),
            redo: Vec::new(),
            cur: None,
            drag: Drag::None,
            text: None,
            surrogate: None,
            caret_on: true,
            palette: false,
            mouse: (cx - vr.l, cy - vr.t),
            hot: None,
            toast: None,
            last_dirty: Rect::default(),
            scale: 1.0,
            closing: false,
        });
        ov.update_scale();
        ov.hover = ov.window_at(ov.mouse.0, ov.mouse.1);
        ov.last_dirty = ov.dynamic_bounds();
        Some(ov)
    }

    // ----- geometry helpers -------------------------------------------------------------

    fn u(&self, v: f32) -> i32 {
        (v * self.scale).round() as i32
    }

    fn uf(&self, v: f32) -> f32 {
        v * self.scale
    }

    fn bounds(&self) -> Rect {
        self.back.bounds()
    }

    fn mon_at(&self, x: i32, y: i32) -> Mon {
        self.mons.iter().find(|m| m.rect.contains(x, y)).copied().unwrap_or_else(|| {
            // nearest monitor by center distance
            *self
                .mons
                .iter()
                .min_by_key(|m| {
                    let (cx, cy) = m.rect.center();
                    ((cx - x) as i64).pow(2) + ((cy - y) as i64).pow(2)
                })
                .unwrap()
        })
    }

    fn mon_for(&self, r: Rect) -> Mon {
        let best = self
            .mons
            .iter()
            .map(|m| {
                let i = m.rect.intersect(r);
                (i.w() as i64 * i.h() as i64, *m)
            })
            .max_by_key(|(a, _)| *a);
        match best {
            Some((a, m)) if a > 0 => m,
            _ => {
                let (cx, cy) = r.center();
                self.mon_at(cx, cy)
            }
        }
    }

    fn update_scale(&mut self) {
        let m = if self.phase == Phase::Editing { self.mon_for(self.sel) } else { self.mon_at(self.mouse.0, self.mouse.1) };
        self.scale = (m.dpi as f32 / 96.0).clamp(1.0, 4.0);
    }

    fn window_at(&self, x: i32, y: i32) -> Option<Rect> {
        if !self.bounds().contains(x, y) {
            return None;
        }
        let m = self.mon_at(x, y).rect;
        self.wins.iter().find(|r| r.contains(x, y)).copied().or(Some(m))
    }

    fn stroke(&self) -> f32 {
        self.size as f32 * self.scale
    }

    fn text_px(&self) -> f32 {
        (12.0 + self.size as f32 * 3.0) * self.scale
    }

    fn width_for(&self, tool: Tool) -> f32 {
        match tool {
            Tool::Marker => (self.size as f32 * 4.0 + 8.0) * self.scale,
            Tool::Pixelate => (self.size as f32 * 2.0 + 6.0) * self.scale,
            _ => self.stroke(),
        }
    }

    // ----- layout ------------------------------------------------------------------------

    fn layout(&self) -> Layout {
        let bs = self.u(34.0);
        let pad = self.u(5.0);
        let gap = self.u(10.0);
        let sep = self.u(9.0);
        let mon = self.mon_for(self.sel).rect;
        let sel = self.sel;
        let tools_list: [Option<Btn>; 14] = [
            Some(Btn::Tool(Tool::Select)),
            Some(Btn::Tool(Tool::Pen)),
            Some(Btn::Tool(Tool::Line)),
            Some(Btn::Tool(Tool::Arrow)),
            Some(Btn::Tool(Tool::Rect)),
            Some(Btn::Tool(Tool::Ellipse)),
            Some(Btn::Tool(Tool::Marker)),
            Some(Btn::Tool(Tool::Text)),
            Some(Btn::Tool(Tool::Pixelate)),
            None,
            Some(Btn::Color),
            None,
            Some(Btn::Undo),
            Some(Btn::Redo),
        ];
        let tw = pad * 2 + bs;
        let th = pad * 2 + bs * 12 + sep * 2;
        let (tx, tools_right) = if sel.r + gap + tw <= mon.r {
            (sel.r + gap, true)
        } else if sel.l - gap - tw >= mon.l {
            (sel.l - gap - tw, false)
        } else {
            (sel.r - gap - tw, false)
        };
        let ty = sel.t.min(mon.b - th).max(mon.t);
        let tools = Rect::xywh(tx, ty, tw, th);
        let mut buttons = Vec::with_capacity(32);
        let mut seps = Vec::new();
        let mut y = ty + pad;
        for b in tools_list {
            match b {
                Some(b) => {
                    buttons.push((b, Rect::xywh(tx + pad, y, bs, bs)));
                    y += bs;
                }
                None => {
                    seps.push(Rect::xywh(tx + pad + self.u(6.0), y + sep / 2, bs - self.u(12.0), 1));
                    y += sep;
                }
            }
        }

        let aw = pad * 2 + bs * 4;
        let ah = pad * 2 + bs;
        let mut ax = (sel.r - aw).min(mon.r - aw).max(mon.l);
        let (ay, actions_below) = if sel.b + gap + ah <= mon.b {
            (sel.b + gap, true)
        } else if sel.t - gap - ah >= mon.t {
            (sel.t - gap - ah, false)
        } else {
            (sel.b - gap - ah, false)
        };
        if Rect::xywh(ax, ay, aw, ah).intersects(tools.inflate(gap / 2)) {
            let left = tools.l - gap - aw;
            ax = if left >= mon.l { left } else { (tools.r + gap).min(mon.r - aw) };
        }
        let actions = Rect::xywh(ax, ay, aw, ah);
        for (i, b) in [Btn::SaveAs, Btn::Save, Btn::Copy, Btn::Close].iter().enumerate() {
            buttons.push((*b, Rect::xywh(ax + pad + i as i32 * bs, ay + pad, bs, bs)));
        }

        let palette = if self.palette {
            let sw = self.u(22.0);
            let sg = self.u(8.0);
            let pp = self.u(12.0);
            let row_gap = self.u(14.0);
            let pw = pp * 2 + sw * 6 + sg * 5;
            let ph = pp * 2 + sw * 2 + sg + row_gap + sw;
            let color_btn = buttons.iter().find(|(b, _)| *b == Btn::Color).map(|(_, r)| *r).unwrap_or(tools);
            let right_x = tools.r + gap;
            let left_x = tools.l - gap - pw;
            let px = if tools_right {
                if right_x + pw <= mon.r { right_x } else { left_x }
            } else if left_x >= mon.l {
                left_x
            } else {
                right_x
            };
            let py = (color_btn.t - pp).min(mon.b - ph).max(mon.t);
            for i in 0..12usize {
                let (cx, cy) = ((i % 6) as i32, (i / 6) as i32);
                buttons.push((Btn::Swatch(i), Rect::xywh(px + pp + cx * (sw + sg), py + pp + cy * (sw + sg), sw, sw)));
            }
            let sy = py + pp + sw * 2 + sg + row_gap;
            for i in 0..SIZES.len() {
                buttons.push((Btn::Size(i), Rect::xywh(px + pp + i as i32 * (sw + sg), sy, sw, sw)));
            }
            Some(Rect::xywh(px, py, pw, ph))
        } else {
            None
        };

        Layout { tools, actions, palette, buttons, seps, tools_right, actions_below }
    }

    fn button_at(&self, lay: &Layout, x: i32, y: i32) -> Option<Btn> {
        lay.buttons.iter().rev().find(|(_, r)| r.contains(x, y)).map(|(b, _)| *b)
    }

    fn handle_at(&self, x: i32, y: i32) -> Option<Handle> {
        let s = self.sel;
        let tol = self.u(7.0);
        if !s.inflate(tol).contains(x, y) {
            return None;
        }
        let near_l = (x - s.l).abs() <= tol;
        let near_r = (x - s.r).abs() <= tol;
        let near_t = (y - s.t).abs() <= tol;
        let near_b = (y - s.b).abs() <= tol;
        Some(match (near_l, near_r, near_t, near_b) {
            (true, _, true, _) => Handle::NW,
            (_, true, true, _) => Handle::NE,
            (true, _, _, true) => Handle::SW,
            (_, true, _, true) => Handle::SE,
            (true, _, _, _) => Handle::W,
            (_, true, _, _) => Handle::E,
            (_, _, true, _) => Handle::N,
            (_, _, _, true) => Handle::S,
            _ => Handle::Move,
        })
    }

    fn tip_text(&self, b: Btn) -> Option<String> {
        let (name, act): (&str, Option<Act>) = match b {
            Btn::Tool(Tool::Select) => ("Select / move", Some(Act::Select)),
            Btn::Tool(Tool::Pen) => ("Pen", Some(Act::Pen)),
            Btn::Tool(Tool::Line) => ("Line", Some(Act::Line)),
            Btn::Tool(Tool::Arrow) => ("Arrow", Some(Act::Arrow)),
            Btn::Tool(Tool::Rect) => ("Rectangle", Some(Act::Rect)),
            Btn::Tool(Tool::Ellipse) => ("Ellipse", Some(Act::Ellipse)),
            Btn::Tool(Tool::Marker) => ("Marker", Some(Act::Marker)),
            Btn::Tool(Tool::Text) => ("Text", Some(Act::Text)),
            Btn::Tool(Tool::Pixelate) => ("Pixelate", Some(Act::Pixelate)),
            Btn::Color => ("Color and size (scroll wheel)", None),
            Btn::Undo => ("Undo", Some(Act::Undo)),
            Btn::Redo => ("Redo", Some(Act::Redo)),
            Btn::SaveAs => ("Save as", Some(Act::SaveAs)),
            Btn::Save => ("Save to folder", Some(Act::Save)),
            Btn::Copy => ("Copy", Some(Act::Copy)),
            Btn::Close => ("Close", None),
            Btn::Swatch(_) | Btn::Size(_) => return None,
        };
        let key = if b == Btn::Close {
            Some("Esc".to_string())
        } else {
            act.map(|a| self.cfg.key(a)).filter(|k| !k.is_none()).map(|k| k.short())
        };
        Some(match key {
            Some(k) => format!("{}   {}", name, k),
            None => name.to_string(),
        })
    }

    /// Where a tooltip goes: (anchor rect it must fit in, alignment: -1 right-aligned, 0 centered, 1 left-aligned).
    fn tip_rect(&self, lay: &Layout, b: Btn, text: &str) -> (Rect, i32) {
        let br = lay.buttons.iter().find(|(x, _)| *x == b).map(|(_, r)| *r).unwrap_or_default();
        let w = ((text.chars().count() as f32 * 7.6 + 24.0) * self.scale) as i32;
        let h = self.u(26.0);
        let mon = self.mon_for(self.sel).rect;
        let in_tools = matches!(b, Btn::Tool(_) | Btn::Color | Btn::Undo | Btn::Redo);
        let (mut r, align) = if in_tools {
            let y = br.t + (br.h() - h) / 2;
            let right = Rect::xywh(lay.tools.r + self.u(8.0), y, w, h);
            let left = Rect::xywh(lay.tools.l - self.u(8.0) - w, y, w, h);
            if (lay.tools_right && right.r <= mon.r) || left.l < mon.l {
                (right, 1)
            } else {
                (left, -1)
            }
        } else {
            let x = br.l + br.w() / 2 - w / 2;
            let y = if lay.actions_below && lay.actions.b + self.u(6.0) + h <= mon.b {
                lay.actions.b + self.u(6.0)
            } else {
                lay.actions.t - self.u(6.0) - h
            };
            (Rect::xywh(x, y, w, h), 0)
        };
        let dx = (mon.l - r.l).max(0) + (mon.r - r.r).min(0);
        let dy = (mon.t - r.t).max(0) + (mon.b - r.b).min(0);
        r = r.offset(dx, dy);
        (r, align)
    }

    fn magnifier_rect(&self) -> Rect {
        let (mx, my) = self.mouse;
        let z = (8.0 * self.scale).round().max(6.0) as i32;
        let side = 15 * z;
        let info = self.u(24.0) + self.u(4.0);
        let gap = self.u(20.0);
        let mon = self.mon_at(mx, my).rect;
        let mut x = mx + gap;
        let mut y = my + gap;
        if x + side > mon.r {
            x = mx - gap - side;
        }
        if y + side + info > mon.b {
            y = my - gap - side - info;
        }
        Rect::xywh(x, y, side, side + info)
    }

    fn label_rect(&self, r: Rect) -> Rect {
        let h = self.u(22.0);
        let w = self.u(110.0);
        let mon = self.mon_for(r).rect;
        if r.t - h - self.u(6.0) >= mon.t {
            Rect::xywh(r.l, r.t - h - self.u(6.0), w, h)
        } else {
            Rect::xywh(r.l + self.u(6.0), r.t + self.u(6.0), w, h)
        }
    }

    /// Everything that can change on screen between frames lies inside this rectangle.
    fn dynamic_bounds(&self) -> Rect {
        let m = self.u(12.0);
        let mut r = Rect::default();
        match self.phase {
            Phase::Selecting => {
                if let Some(h) = self.hover {
                    r = r.union(h.inflate(m)).union(self.label_rect(h).inflate(m));
                }
                if let Drag::Creating { moved: true, .. } = self.drag {
                    r = r.union(self.sel.inflate(m)).union(self.label_rect(self.sel).inflate(m));
                }
                r = r.union(self.magnifier_rect().inflate(m));
            }
            Phase::Editing => {
                r = self.sel.inflate(m).union(self.label_rect(self.sel).inflate(m));
                let lay = self.layout();
                r = r.union(lay.tools.inflate(m)).union(lay.actions.inflate(m));
                if let Some(p) = lay.palette {
                    r = r.union(p.inflate(m));
                }
                if let Some(b) = self.hot {
                    if let Some(t) = self.tip_text(b) {
                        r = r.union(self.tip_rect(&lay, b, &t).0.inflate(self.u(40.0)));
                    }
                }
            }
        }
        r.intersect(self.bounds())
    }

    fn refresh(&mut self) {
        let nb = self.dynamic_bounds();
        let r = nb.union(self.last_dirty);
        self.last_dirty = nb;
        if !self.hwnd.is_null() && !r.is_empty() {
            let w = r.win();
            unsafe { InvalidateRect(self.hwnd, &w, 0) };
        }
    }

    // ----- state changes -----------------------------------------------------------------

    fn enter_editing(&mut self) {
        self.sel = self.sel.intersect(self.bounds());
        if self.sel.is_empty() {
            return;
        }
        self.phase = Phase::Editing;
        self.hover = None;
        self.update_scale();
    }

    fn set_tool(&mut self, t: Tool) {
        self.commit_text();
        self.tool = t;
        self.palette = false;
    }

    fn set_size(&mut self, s: i32) {
        self.size = s.clamp(1, 30);
        self.toast = Some(format!("Size {}", self.size));
        if !self.hwnd.is_null() {
            unsafe { SetTimer(self.hwnd, TIMER_TOAST, 900, None) };
        }
    }

    fn commit_text(&mut self) {
        if let Some(t) = self.text.take() {
            let a = Annot { shape: Shape::Text { x: t.x, y: t.y, text: t.text, px: self.text_px() }, color: self.color, width: 0.0 };
            if a.is_meaningful() {
                self.annots.push(a);
                self.redo.clear();
            }
            if !self.hwnd.is_null() {
                unsafe { KillTimer(self.hwnd, TIMER_CARET) };
            }
        }
    }

    fn text_preview(&self) -> Option<Annot> {
        self.text.as_ref().map(|t| Annot {
            shape: Shape::Text { x: t.x, y: t.y, text: t.text.clone(), px: self.text_px() },
            color: self.color,
            width: 0.0,
        })
    }

    fn undo(&mut self) {
        if self.text.take().is_some() {
            return;
        }
        if let Some(a) = self.annots.pop() {
            self.redo.push(a);
        }
    }

    fn redo_last(&mut self) {
        if let Some(a) = self.redo.pop() {
            self.annots.push(a);
        }
    }

    fn select_monitor(&mut self) {
        self.commit_text();
        self.sel = self.mon_at(self.mouse.0, self.mouse.1).rect;
        self.drag = Drag::None;
        self.enter_editing();
    }

    fn export(&mut self) -> Option<Image> {
        self.commit_text();
        if self.phase != Phase::Editing {
            return None;
        }
        let s = self.sel.intersect(self.bounds());
        if s.is_empty() {
            return None;
        }
        let d = Dib::new(s.w(), s.h())?;
        unsafe { BitBlt(d.hdc, 0, 0, s.w(), s.h(), self.shot.hdc, s.l, s.t, SRCCOPY) };
        let list: Vec<&Annot> = self.annots.iter().collect();
        render_annots(&d, &list, s.l as f32, s.t as f32, d.bounds());
        unsafe { GdiFlush() };
        Some(Image::from_dib(&d))
    }

    fn close(&mut self, act: Option<Act>) {
        if self.closing {
            return;
        }
        let action = match act {
            Some(a) => match self.export() {
                Some(img) => Some((a, img)),
                None => return, // nothing selected yet: ignore copy/save
            },
            None => None,
        };
        self.closing = true;
        OUTCOME.with(|o| *o.borrow_mut() = Some(Outcome { action, color: self.color, size: self.size }));
        if !self.hwnd.is_null() {
            unsafe {
                ShowWindow(self.hwnd, SW_HIDE);
                PostMessageW(self.hwnd, WM_CLOSE_OVERLAY, 0, 0);
            }
        }
    }

    fn do_act(&mut self, a: Act) {
        match a {
            Act::Select => self.set_tool(Tool::Select),
            Act::Pen => self.set_tool(Tool::Pen),
            Act::Line => self.set_tool(Tool::Line),
            Act::Arrow => self.set_tool(Tool::Arrow),
            Act::Rect => self.set_tool(Tool::Rect),
            Act::Ellipse => self.set_tool(Tool::Ellipse),
            Act::Marker => self.set_tool(Tool::Marker),
            Act::Text => self.set_tool(Tool::Text),
            Act::Pixelate => self.set_tool(Tool::Pixelate),
            Act::Copy | Act::Save | Act::SaveAs => self.close(Some(a)),
            Act::Undo => self.undo(),
            Act::Redo => self.redo_last(),
            Act::CaptureArea | Act::CaptureScreen => {}
        }
    }

    fn press(&mut self, b: Btn) {
        match b {
            Btn::Tool(t) => self.set_tool(t),
            Btn::Color => self.palette = !self.palette,
            Btn::Undo => self.undo(),
            Btn::Redo => self.redo_last(),
            Btn::SaveAs => self.close(Some(Act::SaveAs)),
            Btn::Save => self.close(Some(Act::Save)),
            Btn::Copy => self.close(Some(Act::Copy)),
            Btn::Close => self.close(None),
            Btn::Swatch(i) => {
                self.color = PALETTE[i];
                self.palette = false;
            }
            Btn::Size(i) => {
                self.set_size(SIZES[i]);
                self.palette = false;
            }
        }
    }

    // ----- input -------------------------------------------------------------------------

    fn on_down(&mut self, x: i32, y: i32) {
        self.mouse = (x, y);
        if self.phase == Phase::Selecting {
            self.drag = Drag::Creating { x0: x, y0: y, moved: false, prev: self.sel };
            return;
        }
        let lay = self.layout();
        if let Some(b) = self.button_at(&lay, x, y) {
            self.press(b);
            return;
        }
        if self.palette {
            self.palette = false;
            if lay.palette.map(|p| p.contains(x, y)).unwrap_or(false) {
                self.palette = true;
            }
            return;
        }
        match self.tool {
            Tool::Select => {
                self.drag = match self.handle_at(x, y) {
                    Some(Handle::Move) => Drag::Moving { dx: x - self.sel.l, dy: y - self.sel.t },
                    Some(h) => Drag::Resizing { h, orig: self.sel, x0: x, y0: y },
                    None => Drag::Creating { x0: x, y0: y, moved: false, prev: self.sel },
                };
            }
            Tool::Text => {
                self.commit_text();
                let px = self.text_px();
                self.text = Some(TextEdit { x: x as f32, y: y as f32 - px * 0.65, text: String::new() });
                self.caret_on = true;
                if !self.hwnd.is_null() {
                    unsafe { SetTimer(self.hwnd, TIMER_CARET, 530, None) };
                }
            }
            t => {
                self.commit_text();
                let p = pt(x as f32, y as f32);
                let shape = match t {
                    Tool::Pen => Shape::Pen(vec![p]),
                    Tool::Marker => Shape::Marker(vec![p]),
                    Tool::Line => Shape::Line(p, p),
                    Tool::Arrow => Shape::Arrow(p, p),
                    Tool::Rect => Shape::Rect(p, p),
                    Tool::Ellipse => Shape::Ellipse(p, p),
                    _ => Shape::Pixelate(p, p),
                };
                self.cur = Some(Annot { shape, color: self.color, width: self.width_for(t) });
                self.redo.clear();
                self.drag = Drag::Drawing;
            }
        }
    }

    fn on_move(&mut self, x: i32, y: i32, shift: bool) {
        self.mouse = (x, y);
        let b = self.bounds();
        match self.drag {
            Drag::None => {
                if self.phase == Phase::Selecting {
                    self.update_scale();
                    self.hover = self.window_at(x, y);
                } else {
                    let lay = self.layout();
                    self.hot = self.button_at(&lay, x, y);
                }
            }
            Drag::Creating { x0, y0, moved, prev } => {
                let moved = moved || (x - x0).abs() > 3 || (y - y0).abs() > 3;
                self.drag = Drag::Creating { x0, y0, moved, prev };
                if moved {
                    self.hover = None;
                    let (cx, cy) = (x.clamp(0, b.r), y.clamp(0, b.b));
                    self.sel = Rect::from_points(x0, y0, cx, cy);
                }
            }
            Drag::Moving { dx, dy } => {
                let (w, h) = (self.sel.w(), self.sel.h());
                let l = (x - dx).clamp(0, (b.r - w).max(0));
                let t = (y - dy).clamp(0, (b.b - h).max(0));
                self.sel = Rect::xywh(l, t, w, h);
            }
            Drag::Resizing { h, orig, x0, y0 } => {
                let (dx, dy) = (x - x0, y - y0);
                let mut r = orig;
                if matches!(h, Handle::W | Handle::NW | Handle::SW) {
                    r.l += dx;
                }
                if matches!(h, Handle::E | Handle::NE | Handle::SE) {
                    r.r += dx;
                }
                if matches!(h, Handle::N | Handle::NW | Handle::NE) {
                    r.t += dy;
                }
                if matches!(h, Handle::S | Handle::SW | Handle::SE) {
                    r.b += dy;
                }
                self.sel = Rect::from_points(r.l, r.t, r.r, r.b).intersect(b);
            }
            Drag::Drawing => {
                let p = pt(x as f32, y as f32);
                if let Some(a) = &mut self.cur {
                    match &mut a.shape {
                        Shape::Pen(v) | Shape::Marker(v) => {
                            let last = *v.last().unwrap();
                            if (p.X - last.X).abs() + (p.Y - last.Y).abs() >= 1.0 {
                                v.push(p);
                            }
                        }
                        Shape::Line(s, e) | Shape::Arrow(s, e) => *e = if shift { snap45(*s, p) } else { p },
                        Shape::Rect(s, e) | Shape::Ellipse(s, e) | Shape::Pixelate(s, e) => {
                            *e = if shift { square(*s, p) } else { p }
                        }
                        Shape::Text { .. } => {}
                    }
                }
            }
        }
        self.refresh();
    }

    fn on_up(&mut self, x: i32, y: i32) {
        let drag = std::mem::replace(&mut self.drag, Drag::None);
        match drag {
            Drag::Creating { x0, y0, moved, prev } => {
                if moved {
                    let b = self.bounds();
                    let r = Rect::from_points(x0, y0, x.clamp(0, b.r), y.clamp(0, b.b));
                    if r.w() >= 4 && r.h() >= 4 {
                        self.sel = r;
                        self.enter_editing();
                    } else if self.phase == Phase::Editing {
                        self.sel = prev;
                    } else {
                        self.sel = Rect::default();
                        self.hover = self.window_at(x, y);
                    }
                } else if self.phase == Phase::Selecting {
                    if let Some(r) = self.window_at(x, y) {
                        self.sel = r;
                        self.enter_editing();
                    }
                }
            }
            Drag::Drawing => {
                if let Some(a) = self.cur.take() {
                    if a.is_meaningful() {
                        self.annots.push(a);
                        self.redo.clear();
                    }
                }
            }
            Drag::Moving { .. } | Drag::Resizing { .. } => self.update_scale(),
            Drag::None => {}
        }
        let lay = if self.phase == Phase::Editing { Some(self.layout()) } else { None };
        self.hot = lay.and_then(|l| self.button_at(&l, x, y));
        self.refresh();
    }

    fn on_key(&mut self, vk: u32) -> bool {
        let mut mods = 0;
        if key_down(VK_CONTROL) {
            mods |= MOD_CONTROL;
        }
        if key_down(VK_MENU) {
            mods |= MOD_ALT;
        }
        if key_down(VK_SHIFT) {
            mods |= MOD_SHIFT;
        }
        if key_down(VK_LWIN) || key_down(VK_RWIN) {
            mods |= MOD_WIN;
        }
        let ctrl = mods & MOD_CONTROL != 0;

        if self.text.is_some() {
            if vk == VK_ESCAPE as u32 || (vk == VK_RETURN as u32 && ctrl) {
                self.commit_text();
                return true;
            }
            if ctrl && vk == 'V' as u32 {
                if let Some(s) = export::clipboard_text(self.hwnd) {
                    if let Some(t) = &mut self.text {
                        t.text.push_str(&s.replace("\r\n", "\n").replace('\r', "\n"));
                    }
                }
                return true;
            }
            if ctrl && vk == 'Z' as u32 {
                self.text = None;
                return true;
            }
            if mods & (MOD_CONTROL | MOD_ALT | MOD_WIN) == 0 {
                return true; // typing goes through WM_CHAR
            }
            self.commit_text();
        }

        if vk == VK_ESCAPE as u32 {
            if self.palette {
                self.palette = false;
            } else if let Drag::Creating { prev, .. } = self.drag {
                self.drag = Drag::None;
                if self.phase == Phase::Editing {
                    self.sel = prev;
                } else {
                    self.sel = Rect::default();
                }
            } else if self.drag == Drag::Drawing {
                self.drag = Drag::None;
                self.cur = None;
            } else {
                self.close(None);
            }
            return true;
        }
        if ctrl && mods & (MOD_ALT | MOD_SHIFT) == 0 && vk == 'A' as u32 {
            self.select_monitor();
            return true;
        }
        if self.phase != Phase::Editing {
            return false;
        }
        if vk == VK_RETURN as u32 && mods == 0 {
            self.close(Some(Act::Copy));
            return true;
        }
        if vk == VK_OEM_4 as u32 && mods == 0 {
            self.set_size(self.size - 1);
            return true;
        }
        if vk == VK_OEM_6 as u32 && mods == 0 {
            self.set_size(self.size + 1);
            return true;
        }
        let arrows = [(VK_LEFT, -1, 0), (VK_RIGHT, 1, 0), (VK_UP, 0, -1), (VK_DOWN, 0, 1)];
        if let Some((_, dx, dy)) = arrows.iter().find(|(k, _, _)| *k as u32 == vk) {
            if self.drag == Drag::None && mods & (MOD_CONTROL | MOD_ALT | MOD_WIN) == 0 {
                let step = if mods & MOD_SHIFT != 0 { 10 } else { 1 };
                let b = self.bounds();
                let s = self.sel;
                let l = (s.l + dx * step).clamp(0, (b.r - s.w()).max(0));
                let t = (s.t + dy * step).clamp(0, (b.b - s.h()).max(0));
                self.sel = Rect::xywh(l, t, s.w(), s.h());
                return true;
            }
        }
        let pressed = Hotkey::new(mods, vk);
        for a in crate::config::ACTS {
            if !a.is_global() && self.cfg.key(a) == pressed {
                self.do_act(a);
                return true;
            }
        }
        false
    }

    fn on_char(&mut self, ch: u16) {
        let Some(t) = &mut self.text else { return };
        match ch {
            0x08 => {
                t.text.pop();
            }
            0x0D => t.text.push('\n'),
            0xD800..=0xDBFF => self.surrogate = Some(ch),
            0xDC00..=0xDFFF => {
                if let Some(hi) = self.surrogate.take() {
                    t.text.push_str(&String::from_utf16_lossy(&[hi, ch]));
                }
            }
            c if c >= 0x20 && c != 0x7F => {
                if let Some(c) = char::from_u32(c as u32) {
                    t.text.push(c);
                }
            }
            _ => {}
        }
        self.caret_on = true;
    }

    fn cursor(&self) -> HCURSOR {
        let (x, y) = self.mouse;
        if self.phase == Phase::Selecting {
            return load_cursor(IDC_CROSS);
        }
        let lay = self.layout();
        if self.button_at(&lay, x, y).is_some() {
            return load_cursor(IDC_HAND);
        }
        if self.palette {
            return load_cursor(IDC_ARROW);
        }
        match self.tool {
            Tool::Select => match self.handle_at(x, y) {
                Some(Handle::Move) => load_cursor(IDC_SIZEALL),
                Some(Handle::NW | Handle::SE) => load_cursor(IDC_SIZENWSE),
                Some(Handle::NE | Handle::SW) => load_cursor(IDC_SIZENESW),
                Some(Handle::N | Handle::S) => load_cursor(IDC_SIZENS),
                Some(Handle::E | Handle::W) => load_cursor(IDC_SIZEWE),
                None => load_cursor(IDC_CROSS),
            },
            Tool::Text => load_cursor(IDC_IBEAM),
            _ => load_cursor(IDC_CROSS),
        }
    }

    fn handle(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        if self.closing && msg != WM_PAINT {
            return None;
        }
        match msg {
            WM_PAINT => {
                unsafe {
                    let mut ps: PAINTSTRUCT = zeroed();
                    let hdc = BeginPaint(self.hwnd, &mut ps);
                    let mut rc = Rect::from_win(&ps.rcPaint);
                    if self.phase == Phase::Editing {
                        // A pixelated block must be redrawn whole or its average drifts.
                        for a in self.annots.iter().chain(self.cur.iter()) {
                            if let Shape::Pixelate(p, q) = &a.shape {
                                let r = Rect::from_points(p.X as i32, p.Y as i32, q.X as i32, q.Y as i32)
                                    .inflate(2)
                                    .intersect(self.sel);
                                if r.intersects(rc) {
                                    rc = rc.union(r);
                                }
                            }
                        }
                    }
                    rc = rc.intersect(self.bounds());
                    self.render(rc);
                    BitBlt(hdc, rc.l, rc.t, rc.w(), rc.h(), self.back.hdc, rc.l, rc.t, SRCCOPY);
                    EndPaint(self.hwnd, &ps);
                }
                Some(0)
            }
            WM_ERASEBKGND => Some(1),
            WM_SETCURSOR => {
                if (lp & 0xFFFF) as u32 == HTCLIENT {
                    unsafe { SetCursor(self.cursor()) };
                    Some(1)
                } else {
                    None
                }
            }
            WM_MOUSEMOVE => {
                self.on_move(x_of(lp), y_of(lp), wp & MK_SHIFT as usize != 0);
                Some(0)
            }
            WM_LBUTTONDOWN => {
                unsafe { SetCapture(self.hwnd) };
                self.on_down(x_of(lp), y_of(lp));
                unsafe { SetCursor(self.cursor()) };
                self.refresh();
                Some(0)
            }
            WM_LBUTTONUP => {
                unsafe { ReleaseCapture() };
                self.on_up(x_of(lp), y_of(lp));
                Some(0)
            }
            WM_LBUTTONDBLCLK => {
                let (x, y) = (x_of(lp), y_of(lp));
                let lay = self.layout();
                if self.phase == Phase::Editing
                    && self.tool == Tool::Select
                    && self.sel.contains(x, y)
                    && self.button_at(&lay, x, y).is_none()
                {
                    self.close(Some(Act::Copy));
                } else {
                    unsafe { SetCapture(self.hwnd) };
                    self.on_down(x, y);
                    self.refresh();
                }
                Some(0)
            }
            WM_RBUTTONDOWN => {
                if self.drag == Drag::Drawing {
                    self.cur = None;
                    self.drag = Drag::None;
                    unsafe { ReleaseCapture() };
                } else if self.palette {
                    self.palette = false;
                } else if self.text.is_some() {
                    self.commit_text();
                } else if self.phase == Phase::Selecting {
                    self.close(None);
                }
                self.refresh();
                Some(0)
            }
            WM_MOUSEWHEEL => {
                if self.phase == Phase::Editing {
                    let delta = ((wp >> 16) & 0xFFFF) as u16 as i16;
                    self.set_size(self.size + if delta > 0 { 1 } else { -1 });
                    self.refresh();
                }
                Some(0)
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let handled = self.on_key(wp as u32);
                self.refresh();
                if handled {
                    Some(0)
                } else {
                    None
                }
            }
            WM_CHAR => {
                self.on_char(wp as u16);
                self.refresh();
                Some(0)
            }
            WM_TIMER => {
                match wp {
                    TIMER_CARET => self.caret_on = !self.caret_on,
                    TIMER_TOAST => {
                        self.toast = None;
                        unsafe { KillTimer(self.hwnd, TIMER_TOAST) };
                    }
                    _ => {}
                }
                self.refresh();
                Some(0)
            }
            WM_CAPTURECHANGED => {
                if !matches!(self.drag, Drag::None) && lp as HWND != self.hwnd {
                    let (x, y) = self.mouse;
                    self.on_up(x, y);
                }
                Some(0)
            }
            WM_CLOSE => {
                self.close(None);
                Some(0)
            }
            WM_DPICHANGED => Some(0),
            _ => None,
        }
    }

    // ----- drawing -----------------------------------------------------------------------

    fn bright_rect(&self) -> Option<Rect> {
        match self.phase {
            Phase::Editing => Some(self.sel),
            Phase::Selecting => match self.drag {
                Drag::Creating { moved: true, .. } => Some(self.sel),
                _ => self.hover,
            },
        }
    }

    fn render(&mut self, rc: Rect) {
        let rc = rc.intersect(self.bounds());
        if rc.is_empty() {
            return;
        }
        unsafe {
            BitBlt(self.back.hdc, rc.l, rc.t, rc.w(), rc.h(), self.dim.hdc, rc.l, rc.t, SRCCOPY);
            if let Some(b) = self.bright_rect() {
                let r = b.intersect(rc);
                if !r.is_empty() {
                    BitBlt(self.back.hdc, r.l, r.t, r.w(), r.h(), self.shot.hdc, r.l, r.t, SRCCOPY);
                }
            }
        }
        if self.phase == Phase::Editing {
            let clip = self.sel.intersect(rc);
            if !clip.is_empty() {
                let preview = self.text_preview();
                let mut list: Vec<&Annot> = self.annots.iter().collect();
                if let Some(c) = &self.cur {
                    list.push(c);
                }
                if let Some(t) = &preview {
                    list.push(t);
                }
                render_annots(&self.back, &list, 0.0, 0.0, clip);
            }
        }
        {
            let g = G::new(self.back.hdc);
            if !g.ok() {
                return;
            }
            g.clip(rc);
            match self.phase {
                Phase::Selecting => self.draw_selecting(&g),
                Phase::Editing => self.draw_editing(&g),
            }
        }
        if self.phase == Phase::Selecting {
            self.draw_magnifier(rc);
        }
        unsafe { GdiFlush() };
    }

    fn draw_pill_text(&self, g: &G, text: &str, font: &Font, r: Rect, align: i32) {
        let (tw, _) = g.measure(text, font);
        let padx = self.uf(10.0);
        let w = (tw + padx * 2.0).min(r.w() as f32 + 200.0);
        let x = match align {
            1 => r.l as f32,
            -1 => r.r as f32 - w,
            _ => r.l as f32 + (r.w() as f32 - w) / 2.0,
        };
        let h = r.h() as f32;
        g.fill_round(LABEL_BG, x, r.t as f32, w, h, h / 2.0);
        g.text_center(text, font, 0xFFFFFFFF, x, r.t as f32, w, h);
    }

    fn draw_size_label(&self, g: &G, r: Rect) {
        let f = Font::new(&["Segoe UI Semibold", "Segoe UI"], self.uf(12.0), false);
        let lr = self.label_rect(r);
        self.draw_pill_text(g, &format!("{} \u{00D7} {}", r.w(), r.h()), &f, lr, 1);
    }

    fn draw_frame(&self, g: &G, r: Rect, handles: bool) {
        g.frame(ACCENT, 1.0, r.l as f32 - 0.5, r.t as f32 - 0.5, r.w() as f32 + 1.0, r.h() as f32 + 1.0);
        if handles {
            let rad = self.uf(4.5);
            let (cx, cy) = ((r.l + r.r) as f32 / 2.0, (r.t + r.b) as f32 / 2.0);
            let (l, t, rr, b) = (r.l as f32, r.t as f32, r.r as f32, r.b as f32);
            for (x, y) in [(l, t), (cx, t), (rr, t), (rr, cy), (rr, b), (cx, b), (l, b), (l, cy)] {
                g.fill_ellipse(0xFFFFFFFF, x - rad, y - rad, rad * 2.0, rad * 2.0);
                g.ellipse(ACCENT, self.uf(1.5), x - rad, y - rad, rad * 2.0, rad * 2.0);
            }
        }
    }

    fn draw_selecting(&self, g: &G) {
        if let Drag::Creating { moved: true, .. } = self.drag {
            self.draw_frame(g, self.sel, false);
            self.draw_size_label(g, self.sel);
        } else if let Some(h) = self.hover {
            let w = self.uf(2.0);
            g.frame(ACCENT, w, h.l as f32 + w / 2.0, h.t as f32 + w / 2.0, h.w() as f32 - w, h.h() as f32 - w);
            self.draw_size_label(g, h);
        }
    }

    fn draw_icon(&self, g: &G, b: Btn, r: Rect, col: u32, icons: &Font, letter: &Font) {
        let (cx, cy) = ((r.l + r.r) as f32 / 2.0, (r.t + r.b) as f32 / 2.0);
        let s = self.scale;
        let glyph = |ch: char| {
            g.text_center(&ch.to_string(), icons, col, r.l as f32, r.t as f32 + s * 0.5, r.w() as f32, r.h() as f32);
        };
        match b {
            Btn::Tool(Tool::Select) => {
                let p = |x: f32, y: f32| pt(cx + (x - 10.0) * s, cy + (y - 10.0) * s);
                g.fill_polygon(
                    col,
                    &[p(6.0, 3.0), p(6.0, 16.5), p(9.4, 13.2), p(11.8, 18.2), p(14.0, 17.2), p(11.6, 12.3), p(16.2, 12.1)],
                );
            }
            Btn::Tool(Tool::Pen) => glyph('\u{E70F}'),
            Btn::Tool(Tool::Line) => g.line(col, 2.0 * s, cx - 6.0 * s, cy + 6.0 * s, cx + 6.0 * s, cy - 6.0 * s),
            Btn::Tool(Tool::Arrow) => {
                let a = pt(cx - 6.5 * s, cy + 6.5 * s);
                let tip = pt(cx + 6.5 * s, cy - 6.5 * s);
                let (dx, dy) = (0.7071f32, -0.7071f32);
                let hl = 6.5 * s;
                let hw = 3.6 * s;
                let base = pt(tip.X - dx * hl, tip.Y - dy * hl);
                g.line(col, 2.0 * s, a.X, a.Y, base.X + dx * 1.5 * s, base.Y + dy * 1.5 * s);
                g.fill_polygon(col, &[tip, pt(base.X + dy * hw, base.Y - dx * hw), pt(base.X - dy * hw, base.Y + dx * hw)]);
            }
            Btn::Tool(Tool::Rect) => g.stroke_round(col, 1.8 * s, cx - 7.0 * s, cy - 5.5 * s, 14.0 * s, 11.0 * s, 2.0 * s),
            Btn::Tool(Tool::Ellipse) => g.ellipse(col, 1.8 * s, cx - 7.5 * s, cy - 6.0 * s, 15.0 * s, 12.0 * s),
            Btn::Tool(Tool::Marker) => glyph('\u{E7E6}'),
            Btn::Tool(Tool::Text) => g.text_center("T", letter, col, r.l as f32, r.t as f32, r.w() as f32, r.h() as f32),
            Btn::Tool(Tool::Pixelate) => {
                let cell = 4.0 * s;
                let x0 = cx - cell * 1.5 - s;
                let y0 = cy - cell * 1.5 - s;
                for j in 0..3 {
                    for i in 0..3 {
                        let a = if (i + j) % 2 == 0 { col } else { (col & 0x00FF_FFFF) | 0x6000_0000 };
                        g.fill_rect(a, x0 + i as f32 * (cell + s), y0 + j as f32 * (cell + s), cell, cell);
                    }
                }
            }
            Btn::Color => {
                let rad = 7.5 * s;
                g.fill_ellipse(self.color, cx - rad, cy - rad, rad * 2.0, rad * 2.0);
                g.ellipse(col, 1.5 * s, cx - rad, cy - rad, rad * 2.0, rad * 2.0);
            }
            Btn::Undo => glyph('\u{E7A7}'),
            Btn::Redo => glyph('\u{E7A6}'),
            Btn::SaveAs => glyph('\u{E792}'),
            Btn::Save => glyph('\u{E74E}'),
            Btn::Copy => glyph('\u{E8C8}'),
            Btn::Close => glyph('\u{E711}'),
            Btn::Swatch(_) | Btn::Size(_) => {}
        }
    }

    fn draw_panel(&self, g: &G, r: Rect) {
        let rad = self.uf(10.0);
        g.fill_round(PANEL, r.l as f32, r.t as f32, r.w() as f32, r.h() as f32, rad);
        g.stroke_round(PANEL_EDGE, 1.0, r.l as f32 + 0.5, r.t as f32 + 0.5, r.w() as f32 - 1.0, r.h() as f32 - 1.0, rad);
    }

    fn draw_editing(&self, g: &G) {
        let busy = matches!(self.drag, Drag::Drawing | Drag::Creating { .. });
        self.draw_frame(g, self.sel, self.tool == Tool::Select && !busy);
        self.draw_size_label(g, self.sel);

        // text caret and box
        if let Some(t) = &self.text {
            let f = Font::new(&["Segoe UI"], self.text_px(), true);
            let lh = g.font_height(&f);
            let lines: Vec<&str> = t.text.split('\n').collect();
            let maxw = lines.iter().map(|l| g.measure(l, &f).0).fold(0.0f32, f32::max);
            let last_w = g.measure(lines.last().copied().unwrap_or(""), &f).0;
            let pad = self.uf(4.0);
            g.clip(self.sel);
            g.dashed_rect(0xB0FFFFFF, t.x - pad, t.y - pad / 2.0, maxw + pad * 2.0 + self.uf(4.0), lh * lines.len() as f32 + pad);
            if self.caret_on {
                let cx = t.x + last_w + self.uf(1.5);
                let cy = t.y + lh * (lines.len() - 1) as f32;
                g.line(self.color, self.uf(2.0).max(1.5), cx, cy + lh * 0.12, cx, cy + lh * 0.92);
            }
            g.clip(self.bounds());
        }

        let lay = self.layout();
        let icons = Font::new(ICON_FONTS, self.uf(16.0), false);
        let letter = Font::new(&["Segoe UI"], self.uf(17.0), true);
        self.draw_panel(g, lay.tools);
        self.draw_panel(g, lay.actions);
        for s in &lay.seps {
            g.hairline(0x30FFFFFF, s.l as f32, s.t as f32 + 0.5, s.r as f32, s.t as f32 + 0.5);
        }
        for (b, r) in lay.buttons.iter().filter(|(b, _)| !matches!(b, Btn::Swatch(_) | Btn::Size(_))) {
            let enabled = match b {
                Btn::Undo => !self.annots.is_empty() || self.text.is_some(),
                Btn::Redo => !self.redo.is_empty(),
                _ => true,
            };
            let inner = r.inflate(-self.u(3.0));
            let active = matches!(b, Btn::Tool(t) if *t == self.tool);
            if active {
                g.fill_round(ACCENT, inner.l as f32, inner.t as f32, inner.w() as f32, inner.h() as f32, self.uf(7.0));
            } else if self.hot == Some(*b) && enabled {
                g.fill_round(HOVER, inner.l as f32, inner.t as f32, inner.w() as f32, inner.h() as f32, self.uf(7.0));
            }
            self.draw_icon(g, *b, *r, if enabled { ICON } else { ICON_DIM }, &icons, &letter);
        }

        if let Some(p) = lay.palette {
            self.draw_panel(g, p);
            for (b, r) in &lay.buttons {
                match b {
                    Btn::Swatch(i) => {
                        let c = PALETTE[*i];
                        let (x, y, w) = (r.l as f32, r.t as f32, r.w() as f32);
                        if c == self.color {
                            let o = self.uf(3.0);
                            g.ellipse(0xFFFFFFFF, self.uf(2.0), x - o, y - o, w + o * 2.0, w + o * 2.0);
                        } else if self.hot == Some(*b) {
                            let o = self.uf(3.0);
                            g.ellipse(0x80FFFFFF, self.uf(1.5), x - o, y - o, w + o * 2.0, w + o * 2.0);
                        }
                        g.fill_ellipse(c, x, y, w, w);
                        if c == 0xFF000000 {
                            g.ellipse(0x60FFFFFF, 1.0, x, y, w, w);
                        }
                    }
                    Btn::Size(i) => {
                        let (x, y, w) = (r.l as f32, r.t as f32, r.w() as f32);
                        if SIZES[*i] == self.size {
                            g.fill_round(ACCENT, x, y, w, w, self.uf(6.0));
                        } else if self.hot == Some(*b) {
                            g.fill_round(HOVER, x, y, w, w, self.uf(6.0));
                        }
                        let d = (3.0 + SIZES[*i] as f32 * 1.2) * self.scale;
                        g.fill_ellipse(ICON, x + (w - d) / 2.0, y + (w - d) / 2.0, d, d);
                    }
                    _ => {}
                }
            }
        }

        if let Some(b) = self.hot {
            if !self.palette || matches!(b, Btn::Color) {
                if let Some(text) = self.tip_text(b) {
                    let f = Font::new(&["Segoe UI"], self.uf(12.0), false);
                    let (r, align) = self.tip_rect(&lay, b, &text);
                    self.draw_pill_text(g, &text, &f, r, align);
                }
            }
        }

        if let Some(t) = &self.toast {
            let f = Font::new(&["Segoe UI Semibold", "Segoe UI"], self.uf(13.0), false);
            let w = self.u(90.0);
            let h = self.u(28.0);
            let (cx, _) = self.sel.center();
            let r = Rect::xywh(cx - w / 2, self.sel.t + self.u(12.0), w, h);
            self.draw_pill_text(g, t, &f, r, 0);
        }
    }

    fn draw_magnifier(&self, rc: Rect) {
        if matches!(self.drag, Drag::Moving { .. }) || !self.bounds().contains(self.mouse.0, self.mouse.1) {
            return;
        }
        let mr = self.magnifier_rect();
        if !mr.intersects(rc) {
            return;
        }
        let (mx, my) = self.mouse;
        let z = (8.0 * self.scale).round().max(6.0) as i32;
        let n = 15;
        let side = n * z;
        unsafe {
            SetStretchBltMode(self.back.hdc, COLORONCOLOR);
            StretchBlt(self.back.hdc, mr.l, mr.t, side, side, self.shot.hdc, mx - n / 2, my - n / 2, n, n, SRCCOPY);
        }
        let g = G::new(self.back.hdc);
        g.clip(rc);
        let (l, t, s) = (mr.l as f32, mr.t as f32, side as f32);
        // crosshair through the middle row/column
        let c0 = (n / 2 * z) as f32;
        g.fill_rect(0x30FFFFFF, l, t + c0, s, z as f32);
        g.fill_rect(0x30FFFFFF, l + c0, t, z as f32, s);
        g.frame(0xFF000000, 1.0, l + c0 - 0.5, t + c0 - 0.5, z as f32 + 1.0, z as f32 + 1.0);
        g.frame(0xFFFFFFFF, 1.0, l + c0 + 0.5, t + c0 + 0.5, z as f32 - 1.0, z as f32 - 1.0);
        g.frame(0xFFFFFFFF, 1.0, l - 0.5, t - 0.5, s + 1.0, s + 1.0);
        g.frame(0x90000000, 1.0, l - 1.5, t - 1.5, s + 3.0, s + 3.0);
        // position and color under the cursor
        let i = (my.clamp(0, self.shot.h - 1) as usize * self.shot.w as usize + mx.clamp(0, self.shot.w - 1) as usize) * 4;
        let d = self.shot.data();
        let (b, gg, r) = (d[i], d[i + 1], d[i + 2]);
        let text = format!("{}, {}   #{:02X}{:02X}{:02X}", mx + self.origin.0, my + self.origin.1, r, gg, b);
        let f = Font::new(&["Segoe UI"], self.uf(11.5), false);
        let pill = Rect::xywh(mr.l, mr.t + side + self.u(4.0), side, self.u(24.0));
        g.fill_round(LABEL_BG, l, pill.t as f32, s, pill.h() as f32, self.uf(6.0));
        let sw = self.uf(10.0);
        let col = 0xFF00_0000 | (r as u32) << 16 | (gg as u32) << 8 | b as u32;
        g.fill_round(col, l + self.uf(7.0), pill.t as f32 + (pill.h() as f32 - sw) / 2.0, sw, sw, self.uf(2.0));
        g.text_center(&text, &f, 0xFFFFFFFF, l + self.uf(12.0), pill.t as f32, s - self.uf(12.0), pill.h() as f32);
    }
}

/// Renders scripted overlay states to PNG files so the drawing can be checked without
/// clicking through it. Debug builds only: `snapmark --selftest <folder>`.
#[cfg(debug_assertions)]
pub fn selftest(dir: &std::path::Path) {
    fn save_region(d: &Dib, r: Rect, path: &std::path::Path) {
        let r = r.intersect(d.bounds());
        let mut bgra = Vec::with_capacity((r.w() * r.h() * 4) as usize);
        let data = d.data();
        for y in r.t..r.b {
            let s = (y as usize * d.w as usize + r.l as usize) * 4;
            bgra.extend_from_slice(&data[s..s + r.w() as usize * 4]);
        }
        for px in bgra.chunks_exact_mut(4) {
            px[3] = 255;
        }
        let img = Image { w: r.w() as u32, h: r.h() as u32, bgra };
        let _ = export::save_png(path, &img);
    }
    let _ = std::fs::create_dir_all(dir);
    let cfg = Config::default();
    let mut ov = Overlay::build(null_mut(), &cfg).expect("capture failed");
    let m = ov.mons.iter().find(|m| m.rect.contains(-ov.origin.0, -ov.origin.1)).copied().unwrap_or(ov.mons[0]).rect;

    ov.on_move(m.l + m.w() / 2, m.t + m.h() / 2, false);
    ov.render(ov.bounds());
    save_region(&ov.back, m, &dir.join("1-selecting.png"));

    ov.sel = Rect::xywh(m.l + m.w() / 5, m.t + m.h() / 6, m.w() / 2, m.h() / 2);
    ov.enter_editing();
    let s = ov.sel;
    let f = |fx: f32, fy: f32| pt(s.l as f32 + s.w() as f32 * fx, s.t as f32 + s.h() as f32 * fy);
    let mut wave = Vec::new();
    for i in 0..60 {
        let t = i as f32 / 59.0;
        wave.push(f(0.08 + 0.3 * t, 0.2 + 0.06 * (t * 12.0).sin()));
    }
    let w = ov.stroke();
    ov.annots.push(Annot { shape: Shape::Pen(wave), color: 0xFFFF3B30, width: w });
    ov.annots.push(Annot { shape: Shape::Arrow(f(0.1, 0.8), f(0.4, 0.45)), color: 0xFFFF3B30, width: w });
    ov.annots.push(Annot { shape: Shape::Rect(f(0.5, 0.15), f(0.8, 0.4)), color: 0xFF0A84FF, width: w });
    ov.annots.push(Annot { shape: Shape::Ellipse(f(0.55, 0.5), f(0.9, 0.85)), color: 0xFF34C759, width: w });
    ov.annots.push(Annot { shape: Shape::Marker(vec![f(0.1, 0.6), f(0.45, 0.6)]), color: 0xFFFFCC00, width: ov.width_for(Tool::Marker) });
    ov.annots.push(Annot { shape: Shape::Pixelate(f(0.12, 0.3), f(0.35, 0.42)), color: 0, width: ov.width_for(Tool::Pixelate) });
    ov.annots.push(Annot {
        shape: Shape::Text { x: f(0.5, 0.9).X, y: f(0.5, 0.9).Y, text: "Hello from Snapmark".into(), px: ov.text_px() },
        color: 0xFFFFFFFF,
        width: 0.0,
    });
    ov.tool = Tool::Arrow;
    let lay = ov.layout();
    let pen = lay.buttons.iter().find(|(b, _)| *b == Btn::Tool(Tool::Pen)).unwrap().1;
    ov.on_move(pen.l + 4, pen.t + 4, false);
    ov.render(ov.bounds());
    save_region(&ov.back, m, &dir.join("2-editing.png"));

    ov.palette = true;
    let lay = ov.layout();
    let sw = lay.buttons.iter().find(|(b, _)| *b == Btn::Swatch(3)).unwrap().1;
    ov.on_move(sw.l + 2, sw.t + 2, false);
    ov.render(ov.bounds());
    save_region(&ov.back, m, &dir.join("3-palette.png"));

    ov.palette = false;
    ov.hot = None;
    ov.tool = Tool::Text;
    let p = f(0.15, 0.1);
    ov.text = Some(TextEdit { x: p.X, y: p.Y, text: "Typing here\nsecond line".into() });
    ov.caret_on = true;
    ov.render(ov.bounds());
    save_region(&ov.back, m, &dir.join("4-text.png"));

    let img = ov.export().expect("export");
    let _ = export::save_png(&dir.join("5-export.png"), &img);
}
