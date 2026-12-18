//! Settings: keyboard shortcuts, save folder and editor defaults, stored in
//! %APPDATA%\Snapmark\settings.ini as plain `key=value` lines.

use std::path::PathBuf;

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN};

/// A key plus modifiers (MOD_* bits as used by RegisterHotKey). `vk == 0` means "not set".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hotkey {
    pub mods: u32,
    pub vk: u32,
}

const KEY_NAMES: &[(u32, &str)] = &[
    (0x2C, "PrintScreen"),
    (0x20, "Space"),
    (0x0D, "Enter"),
    (0x09, "Tab"),
    (0x1B, "Esc"),
    (0x08, "Backspace"),
    (0x2D, "Insert"),
    (0x2E, "Delete"),
    (0x24, "Home"),
    (0x23, "End"),
    (0x21, "PageUp"),
    (0x22, "PageDown"),
    (0x25, "Left"),
    (0x26, "Up"),
    (0x27, "Right"),
    (0x28, "Down"),
    (0x13, "Pause"),
    (0x91, "ScrollLock"),
    (0x6A, "NumStar"),
    (0x6B, "NumPlus"),
    (0x6D, "NumMinus"),
    (0x6E, "NumDot"),
    (0x6F, "NumSlash"),
    (0xBA, ";"),
    (0xBB, "="),
    (0xBC, ","),
    (0xBD, "-"),
    (0xBE, "."),
    (0xBF, "/"),
    (0xC0, "`"),
    (0xDB, "["),
    (0xDC, "\\"),
    (0xDD, "]"),
    (0xDE, "'"),
];

pub fn key_name(vk: u32) -> String {
    match vk {
        0x30..=0x39 | 0x41..=0x5A => char::from_u32(vk).unwrap().to_string(),
        0x60..=0x69 => format!("Num{}", vk - 0x60),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        _ => KEY_NAMES
            .iter()
            .find(|(k, _)| *k == vk)
            .map(|(_, n)| n.to_string())
            .unwrap_or_else(|| format!("Key{:02X}", vk)),
    }
}

fn parse_key(name: &str) -> Option<u32> {
    let n = name.trim();
    if n.len() == 1 {
        let c = n.chars().next()?.to_ascii_uppercase();
        if c.is_ascii_alphanumeric() {
            return Some(c as u32);
        }
    }
    if let Some(rest) = n.strip_prefix("Num") {
        if let Ok(d) = rest.parse::<u32>() {
            if d <= 9 {
                return Some(0x60 + d);
            }
        }
    }
    if let Some(rest) = n.strip_prefix('F').or_else(|| n.strip_prefix('f')) {
        if let Ok(d) = rest.parse::<u32>() {
            if (1..=24).contains(&d) {
                return Some(0x6F + d);
            }
        }
    }
    if let Some(rest) = n.strip_prefix("Key") {
        if let Ok(v) = u32::from_str_radix(rest, 16) {
            return Some(v);
        }
    }
    KEY_NAMES.iter().find(|(_, s)| s.eq_ignore_ascii_case(n)).map(|(k, _)| *k)
}

impl Hotkey {
    pub const NONE: Hotkey = Hotkey { mods: 0, vk: 0 };

    pub const fn new(mods: u32, vk: u32) -> Hotkey {
        Hotkey { mods, vk }
    }

    pub fn is_none(&self) -> bool {
        self.vk == 0
    }

    fn parts(&self) -> Vec<String> {
        let mut v = Vec::new();
        if self.mods & MOD_CONTROL != 0 {
            v.push("Ctrl".to_string());
        }
        if self.mods & MOD_ALT != 0 {
            v.push("Alt".to_string());
        }
        if self.mods & MOD_SHIFT != 0 {
            v.push("Shift".to_string());
        }
        if self.mods & MOD_WIN != 0 {
            v.push("Win".to_string());
        }
        v.push(key_name(self.vk));
        v
    }

    /// Form stored in the settings file, e.g. `Ctrl+Shift+S`.
    pub fn to_config(&self) -> String {
        if self.is_none() {
            "None".into()
        } else {
            self.parts().join("+")
        }
    }

    /// Form shown to people, e.g. `Ctrl + Shift + S`.
    pub fn display(&self) -> String {
        if self.is_none() {
            "None".into()
        } else {
            self.parts().join(" + ")
        }
    }

    /// Short form for menus and tooltips, e.g. `Ctrl+S`; PrintScreen becomes PrtSc.
    pub fn short(&self) -> String {
        self.to_config().replace("PrintScreen", "PrtSc")
    }

    pub fn parse(s: &str) -> Option<Hotkey> {
        let s = s.trim();
        if s.is_empty() || s.eq_ignore_ascii_case("none") {
            return Some(Hotkey::NONE);
        }
        let mut mods = 0;
        let parts: Vec<&str> = s.split('+').map(|p| p.trim()).collect();
        let (key, modifiers) = parts.split_last()?;
        for m in modifiers {
            match m.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => mods |= MOD_CONTROL,
                "alt" => mods |= MOD_ALT,
                "shift" => mods |= MOD_SHIFT,
                "win" | "windows" => mods |= MOD_WIN,
                _ => return None,
            }
        }
        Some(Hotkey { mods, vk: parse_key(key)? })
    }
}

/// Everything a shortcut can be bound to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    CaptureArea,
    CaptureScreen,
    Select,
    Pen,
    Line,
    Arrow,
    Rect,
    Ellipse,
    Marker,
    Text,
    Pixelate,
    Copy,
    Save,
    SaveAs,
    Undo,
    Redo,
}

pub const N_ACTS: usize = 16;

pub const ACTS: [Act; N_ACTS] = [
    Act::CaptureArea,
    Act::CaptureScreen,
    Act::Select,
    Act::Pen,
    Act::Line,
    Act::Arrow,
    Act::Rect,
    Act::Ellipse,
    Act::Marker,
    Act::Text,
    Act::Pixelate,
    Act::Copy,
    Act::Save,
    Act::SaveAs,
    Act::Undo,
    Act::Redo,
];

impl Act {
    pub fn index(self) -> usize {
        ACTS.iter().position(|a| *a == self).unwrap()
    }

    pub fn id(self) -> &'static str {
        match self {
            Act::CaptureArea => "capture_area",
            Act::CaptureScreen => "capture_screen",
            Act::Select => "tool_select",
            Act::Pen => "tool_pen",
            Act::Line => "tool_line",
            Act::Arrow => "tool_arrow",
            Act::Rect => "tool_rectangle",
            Act::Ellipse => "tool_ellipse",
            Act::Marker => "tool_marker",
            Act::Text => "tool_text",
            Act::Pixelate => "tool_pixelate",
            Act::Copy => "copy",
            Act::Save => "save",
            Act::SaveAs => "save_as",
            Act::Undo => "undo",
            Act::Redo => "redo",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Act::CaptureArea => "Capture area",
            Act::CaptureScreen => "Full screen (save + copy)",
            Act::Select => "Select / move",
            Act::Pen => "Pen",
            Act::Line => "Line",
            Act::Arrow => "Arrow",
            Act::Rect => "Rectangle",
            Act::Ellipse => "Ellipse",
            Act::Marker => "Marker",
            Act::Text => "Text",
            Act::Pixelate => "Pixelate",
            Act::Copy => "Copy",
            Act::Save => "Save",
            Act::SaveAs => "Save as",
            Act::Undo => "Undo",
            Act::Redo => "Redo",
        }
    }

    pub fn default_key(self) -> Hotkey {
        let k = |c: char| Hotkey::new(0, c as u32);
        let ctrl = |c: char| Hotkey::new(MOD_CONTROL, c as u32);
        match self {
            Act::CaptureArea => Hotkey::new(0, 0x2C),
            Act::CaptureScreen => Hotkey::new(MOD_SHIFT, 0x2C),
            Act::Select => k('V'),
            Act::Pen => k('P'),
            Act::Line => k('L'),
            Act::Arrow => k('A'),
            Act::Rect => k('R'),
            Act::Ellipse => k('E'),
            Act::Marker => k('M'),
            Act::Text => k('T'),
            Act::Pixelate => k('B'),
            Act::Copy => ctrl('C'),
            Act::Save => ctrl('S'),
            Act::SaveAs => Hotkey::new(MOD_CONTROL | MOD_SHIFT, 'S' as u32),
            Act::Undo => ctrl('Z'),
            Act::Redo => ctrl('Y'),
        }
    }

    pub fn is_global(self) -> bool {
        matches!(self, Act::CaptureArea | Act::CaptureScreen)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub keys: [Hotkey; N_ACTS],
    pub save_dir: String,
    pub autosave_on_copy: bool,
    pub notify_on_save: bool,
    pub color: u32,
    pub size: i32,
}

pub const DEFAULT_COLOR: u32 = 0xFFFF3B30;
pub const DEFAULT_SIZE: i32 = 3;

impl Default for Config {
    fn default() -> Config {
        let mut keys = [Hotkey::NONE; N_ACTS];
        for (i, a) in ACTS.iter().enumerate() {
            keys[i] = a.default_key();
        }
        Config {
            keys,
            save_dir: default_save_dir(),
            autosave_on_copy: false,
            notify_on_save: true,
            color: DEFAULT_COLOR,
            size: DEFAULT_SIZE,
        }
    }
}

pub fn default_save_dir() -> String {
    let pictures = crate::app::known_pictures_dir()
        .or_else(|| std::env::var("USERPROFILE").ok().map(|p| format!("{}\\Pictures", p)))
        .unwrap_or_else(|| ".".into());
    format!("{}\\Screenshots", pictures)
}

pub fn config_dir() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("Snapmark")
}

fn parse_bool(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

impl Config {
    pub fn key(&self, a: Act) -> Hotkey {
        self.keys[a.index()]
    }

    pub fn load() -> Config {
        let mut c = Config::default();
        let Ok(text) = std::fs::read_to_string(config_dir().join("settings.ini")) else {
            return c;
        };
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            if let Some(a) = ACTS.iter().find(|a| a.id() == k) {
                if let Some(h) = Hotkey::parse(v) {
                    c.keys[a.index()] = h;
                }
                continue;
            }
            match k {
                "save_dir" if !v.is_empty() => c.save_dir = v.to_string(),
                "autosave_on_copy" => c.autosave_on_copy = parse_bool(v).unwrap_or(c.autosave_on_copy),
                "notify_on_save" => c.notify_on_save = parse_bool(v).unwrap_or(c.notify_on_save),
                "color" => {
                    if let Ok(rgb) = u32::from_str_radix(v.trim_start_matches('#'), 16) {
                        c.color = 0xFF00_0000 | (rgb & 0x00FF_FFFF);
                    }
                }
                "size" => {
                    if let Ok(s) = v.parse::<i32>() {
                        c.size = s.clamp(1, 30);
                    }
                }
                _ => {}
            }
        }
        c
    }

    pub fn save(&self) -> std::io::Result<()> {
        let dir = config_dir();
        std::fs::create_dir_all(&dir)?;
        let mut s = String::from("# Snapmark settings. Shortcuts look like: Ctrl+Shift+S, PrintScreen, F9, None\n");
        for a in ACTS {
            s.push_str(&format!("{}={}\n", a.id(), self.key(a).to_config()));
        }
        s.push_str(&format!("save_dir={}\n", self.save_dir));
        s.push_str(&format!("autosave_on_copy={}\n", self.autosave_on_copy as u8));
        s.push_str(&format!("notify_on_save={}\n", self.notify_on_save as u8));
        s.push_str(&format!("color=#{:06X}\n", self.color & 0x00FF_FFFF));
        s.push_str(&format!("size={}\n", self.size));
        std::fs::write(dir.join("settings.ini"), s)
    }

    /// Pairs of actions that share a shortcut where it matters: two global
    /// shortcuts, two editor shortcuts, or an editor shortcut that a global one would swallow.
    pub fn conflicts(&self) -> Vec<(Act, Act)> {
        let mut out = Vec::new();
        for i in 0..N_ACTS {
            for j in (i + 1)..N_ACTS {
                let (a, b) = (ACTS[i], ACTS[j]);
                if !self.keys[i].is_none() && self.keys[i] == self.keys[j] {
                    out.push((a, b));
                }
            }
        }
        out
    }
}
