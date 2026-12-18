//! The Settings dialog (layout lives in res/app.rc). Each shortcut is a button: click it,
//! press the keys you want, and it records them. Esc cancels, Backspace clears.

use std::cell::RefCell;
use std::mem::zeroed;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{CheckDlgButton, IsDlgButtonChecked};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::config::{Config, Hotkey, ACTS, N_ACTS};
use crate::util::{from_wide, wide};

pub const IDD_SETTINGS: u16 = 101;
const IDC_HK: i32 = 1000;
const IDC_SAVEDIR: i32 = 1100;
const IDC_BROWSE: i32 = 1101;
const IDC_AUTOSAVE: i32 = 1102;
const IDC_NOTIFY: i32 = 1103;
const IDC_STARTUP: i32 = 1104;
const IDC_RESET: i32 = 1105;
const IDC_OPENDIR: i32 = 1106;
const IDC_STATUS: i32 = 1108;
const IDC_LABEL: i32 = 1200;

const WM_REC_PROGRESS: u32 = WM_APP + 20;
const WM_REC_KEY: u32 = WM_APP + 21;
const WM_REC_UNHOOK: u32 = WM_APP + 22;

pub struct Result {
    pub cfg: Config,
    pub startup: bool,
}

struct Dlg {
    cfg: Config,
    startup: bool,
    status: String,
    recording: Option<usize>,
}

#[derive(Default)]
struct Rec {
    dlg: isize,
    hook: isize,
    down: Vec<u32>,
    done: bool,
}

thread_local! {
    static DLG: RefCell<Option<Dlg>> = const { RefCell::new(None) };
    static REC: RefCell<Rec> = RefCell::new(Rec::default());
}

fn mod_bit(vk: u32) -> u32 {
    match vk as u16 {
        VK_LCONTROL | VK_RCONTROL | VK_CONTROL => MOD_CONTROL,
        VK_LMENU | VK_RMENU | VK_MENU => MOD_ALT,
        VK_LSHIFT | VK_RSHIFT | VK_SHIFT => MOD_SHIFT,
        VK_LWIN | VK_RWIN => MOD_WIN,
        _ => 0,
    }
}

/// While recording, every key goes to us instead of Windows, so Print Screen, Win+… and
/// Alt+… combinations can be captured without triggering anything else.
unsafe extern "system" fn rec_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 {
        let kb = &*(lp as *const KBDLLHOOKSTRUCT);
        let vk = kb.vkCode;
        let down = wp == WM_KEYDOWN as usize || wp == WM_SYSKEYDOWN as usize;
        let swallow = REC.with(|r| {
            let mut r = r.borrow_mut();
            let dlg = r.dlg as HWND;
            if down {
                if r.done {
                    return false;
                }
                if !r.down.contains(&vk) {
                    r.down.push(vk);
                }
                let mods = r.down.iter().fold(0, |m, k| m | mod_bit(*k));
                if mod_bit(vk) != 0 {
                    PostMessageW(dlg, WM_REC_PROGRESS, mods as usize, 0);
                } else {
                    r.done = true;
                    PostMessageW(dlg, WM_REC_KEY, vk as usize, mods as isize);
                }
                true
            } else if let Some(pos) = r.down.iter().position(|k| *k == vk) {
                r.down.remove(pos);
                if r.done && r.down.is_empty() {
                    PostMessageW(dlg, WM_REC_UNHOOK, 0, 0);
                } else if !r.done {
                    let mods = r.down.iter().fold(0, |m, k| m | mod_bit(*k));
                    PostMessageW(dlg, WM_REC_PROGRESS, mods as usize, 0);
                }
                true
            } else {
                false
            }
        });
        if swallow {
            return 1;
        }
    }
    CallNextHookEx(null_mut(), code, wp, lp)
}

fn unhook() {
    REC.with(|r| {
        let mut r = r.borrow_mut();
        if r.hook != 0 {
            unsafe { UnhookWindowsHookEx(r.hook as HHOOK) };
        }
        *r = Rec::default();
    });
}

fn set_text(dlg: HWND, id: i32, s: &str) {
    let w = wide(s);
    unsafe { SetDlgItemTextW(dlg, id, w.as_ptr()) };
}

fn get_text(dlg: HWND, id: i32) -> String {
    let mut buf = vec![0u16; 2048];
    unsafe { GetDlgItemTextW(dlg, id, buf.as_mut_ptr(), buf.len() as i32) };
    from_wide(&buf)
}

fn set_check(dlg: HWND, id: i32, on: bool) {
    unsafe { CheckDlgButton(dlg, id, if on { 1 } else { 0 }) };
}

fn get_check(dlg: HWND, id: i32) -> bool {
    unsafe { IsDlgButtonChecked(dlg, id) == 1 }
}

fn refresh_keys(dlg: HWND) {
    let keys = DLG.with(|d| d.borrow().as_ref().map(|d| d.cfg.keys)).unwrap_or([Hotkey::NONE; N_ACTS]);
    for (i, k) in keys.iter().enumerate() {
        set_text(dlg, IDC_HK + i as i32, &k.display());
    }
}

fn start_recording(dlg: HWND, idx: usize) {
    stop_recording(dlg);
    DLG.with(|d| {
        if let Some(d) = d.borrow_mut().as_mut() {
            d.recording = Some(idx);
        }
    });
    set_text(dlg, IDC_HK + idx as i32, "Press keys...  (Esc cancels)");
    let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(rec_proc), GetModuleHandleW(null_mut()), 0) };
    REC.with(|r| {
        let mut r = r.borrow_mut();
        *r = Rec { dlg: dlg as isize, hook: hook as isize, down: Vec::new(), done: false };
    });
}

fn stop_recording(dlg: HWND) {
    unhook();
    let was = DLG.with(|d| d.borrow_mut().as_mut().and_then(|d| d.recording.take()));
    if was.is_some() {
        refresh_keys(dlg);
    }
}

unsafe extern "system" fn browse_cb(hwnd: HWND, msg: u32, _lp: LPARAM, data: LPARAM) -> i32 {
    if msg == BFFM_INITIALIZED {
        SendMessageW(hwnd, BFFM_SETSELECTIONW, 1, data);
    }
    0
}

fn browse_folder(dlg: HWND, current: &str) -> Option<String> {
    let cur = wide(current);
    let title = wide("Choose where screenshots are saved");
    unsafe {
        let mut bi: BROWSEINFOW = zeroed();
        bi.hwndOwner = dlg;
        bi.lpszTitle = title.as_ptr();
        bi.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE;
        bi.lpfn = Some(browse_cb);
        bi.lParam = cur.as_ptr() as LPARAM;
        let pidl = SHBrowseForFolderW(&bi);
        if pidl.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 1024];
        let ok = SHGetPathFromIDListW(pidl, buf.as_mut_ptr()) != 0;
        CoTaskMemFree(pidl as *const _);
        if ok {
            Some(from_wide(&buf))
        } else {
            None
        }
    }
}

fn load_fields(dlg: HWND) {
    let (cfg, startup, status) =
        DLG.with(|d| d.borrow().as_ref().map(|d| (d.cfg.clone(), d.startup, d.status.clone()))).unwrap();
    for (i, a) in ACTS.iter().enumerate() {
        set_text(dlg, IDC_LABEL + i as i32, a.label());
    }
    refresh_keys(dlg);
    set_text(dlg, IDC_SAVEDIR, &cfg.save_dir);
    set_check(dlg, IDC_AUTOSAVE, cfg.autosave_on_copy);
    set_check(dlg, IDC_NOTIFY, cfg.notify_on_save);
    set_check(dlg, IDC_STARTUP, startup);
    set_text(dlg, IDC_STATUS, &status);
}

unsafe extern "system" fn dlg_proc(dlg: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    match msg {
        WM_INITDIALOG => {
            let icon = crate::app::app_icon(true);
            if !icon.is_null() {
                SendMessageW(dlg, WM_SETICON, ICON_BIG as usize, icon as isize);
                SendMessageW(dlg, WM_SETICON, ICON_SMALL as usize, crate::app::app_icon(false) as isize);
            }
            load_fields(dlg);
            SetForegroundWindow(dlg);
            1
        }
        WM_COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let code = ((wp >> 16) & 0xFFFF) as u32;
            if (IDC_HK..IDC_HK + N_ACTS as i32).contains(&id) {
                if code == BN_CLICKED {
                    start_recording(dlg, (id - IDC_HK) as usize);
                }
                return 1;
            }
            if code == BN_CLICKED || id == IDOK || id == IDCANCEL {
                stop_recording(dlg);
            }
            match id {
                IDC_BROWSE => {
                    if let Some(p) = browse_folder(dlg, &get_text(dlg, IDC_SAVEDIR)) {
                        set_text(dlg, IDC_SAVEDIR, &p);
                    }
                }
                IDC_OPENDIR => {
                    let p = get_text(dlg, IDC_SAVEDIR);
                    let _ = std::fs::create_dir_all(&p);
                    crate::app::shell_open(&p);
                }
                IDC_RESET => {
                    let d = Config::default();
                    DLG.with(|x| {
                        if let Some(x) = x.borrow_mut().as_mut() {
                            x.cfg.keys = d.keys;
                        }
                    });
                    refresh_keys(dlg);
                    set_text(dlg, IDC_SAVEDIR, &d.save_dir);
                    set_check(dlg, IDC_AUTOSAVE, d.autosave_on_copy);
                    set_check(dlg, IDC_NOTIFY, d.notify_on_save);
                }
                IDOK => {
                    let dir = get_text(dlg, IDC_SAVEDIR).trim().to_string();
                    let conflicts = DLG.with(|d| {
                        let mut d = d.borrow_mut();
                        let d = d.as_mut().unwrap();
                        if !dir.is_empty() {
                            d.cfg.save_dir = dir.clone();
                        }
                        d.cfg.autosave_on_copy = get_check(dlg, IDC_AUTOSAVE);
                        d.cfg.notify_on_save = get_check(dlg, IDC_NOTIFY);
                        d.startup = get_check(dlg, IDC_STARTUP);
                        d.cfg.conflicts()
                    });
                    if let Some((a, b)) = conflicts.first() {
                        let k = DLG.with(|d| d.borrow().as_ref().unwrap().cfg.key(*a));
                        let text = wide(&format!(
                            "\"{}\" and \"{}\" both use {}.\n\nPick a different shortcut for one of them.",
                            a.label(),
                            b.label(),
                            k.display()
                        ));
                        let cap = wide("Snapmark");
                        MessageBoxW(dlg, text.as_ptr(), cap.as_ptr(), MB_ICONWARNING | MB_OK);
                        return 1;
                    }
                    EndDialog(dlg, IDOK as isize);
                }
                IDCANCEL => {
                    EndDialog(dlg, IDCANCEL as isize);
                }
                _ => return 0,
            }
            1
        }
        WM_REC_PROGRESS => {
            let idx = DLG.with(|d| d.borrow().as_ref().and_then(|d| d.recording));
            if let Some(i) = idx {
                let mods = wp as u32;
                let mut parts = Vec::new();
                for (bit, name) in [(MOD_CONTROL, "Ctrl"), (MOD_ALT, "Alt"), (MOD_SHIFT, "Shift"), (MOD_WIN, "Win")] {
                    if mods & bit != 0 {
                        parts.push(name);
                    }
                }
                let s = if parts.is_empty() {
                    "Press keys...  (Esc cancels)".to_string()
                } else {
                    format!("{} + ...", parts.join(" + "))
                };
                set_text(dlg, IDC_HK + i as i32, &s);
            }
            1
        }
        WM_REC_KEY => {
            let vk = wp as u32;
            let mods = lp as u32;
            DLG.with(|d| {
                if let Some(d) = d.borrow_mut().as_mut() {
                    if let Some(i) = d.recording.take() {
                        if mods == 0 && vk == VK_ESCAPE as u32 {
                            // cancelled: keep the old shortcut
                        } else if mods == 0 && vk == VK_BACK as u32 {
                            d.cfg.keys[i] = Hotkey::NONE;
                        } else {
                            d.cfg.keys[i] = Hotkey::new(mods, vk);
                        }
                    }
                }
            });
            refresh_keys(dlg);
            if REC.with(|r| r.borrow().down.is_empty()) {
                unhook();
            }
            1
        }
        WM_REC_UNHOOK => {
            unhook();
            1
        }
        WM_ACTIVATE => {
            if (wp & 0xFFFF) as u32 == WA_INACTIVE {
                stop_recording(dlg);
            }
            0
        }
        WM_CLOSE => {
            stop_recording(dlg);
            EndDialog(dlg, IDCANCEL as isize);
            1
        }
        _ => 0,
    }
}

/// Shows the dialog modally. Returns the new settings if the person pressed Save.
pub fn show(owner: HWND, cfg: &Config, startup: bool, status: String) -> Option<Result> {
    DLG.with(|d| *d.borrow_mut() = Some(Dlg { cfg: cfg.clone(), startup, status, recording: None }));
    let r = unsafe {
        DialogBoxParamW(GetModuleHandleW(null_mut()), IDD_SETTINGS as usize as *const u16, owner, Some(dlg_proc), 0)
    };
    unhook();
    let d = DLG.with(|d| d.borrow_mut().take());
    if r == IDOK as isize {
        d.map(|d| Result { cfg: d.cfg, startup: d.startup })
    } else {
        None
    }
}
