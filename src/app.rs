//! The always-running part: a hidden window that owns the tray icon and the global shortcuts,
//! opens the overlay, and does the copying/saving once the overlay closes.

use std::cell::RefCell;
use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_APARTMENTTHREADED};
use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Controls::{InitCommonControlsEx, LoadIconMetric, ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX, LIM_LARGE, LIM_SMALL};
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::config::{Act, Config};
use crate::export::{self, Image};
use crate::hotkeys::{self, Mode};
use crate::util::{copy_wide, wide, x_of, y_of};
use crate::{capture, gdip, overlay, settings};

pub const WM_TRAY: u32 = WM_APP + 1;
pub const WM_COMMAND_LINE: u32 = WM_APP + 2;
pub const WM_OVERLAY_DONE: u32 = WM_APP + 3;
const MAIN_CLASS: &str = "SnapmarkMain";
const HK_AREA: i32 = 1;
const HK_SCREEN: i32 = 2;
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "Snapmark";

const NIN_SELECT: u32 = WM_USER;
const NIN_KEYSELECT: u32 = WM_USER + 1;
const NIN_BALLOONUSERCLICK: u32 = WM_USER + 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cmd {
    None,
    CaptureArea,
    CaptureScreen,
    Settings,
    Quit,
    OpenFolder,
}

impl Cmd {
    fn code(self) -> usize {
        self as usize
    }

    fn from_code(v: usize) -> Cmd {
        match v {
            1 => Cmd::CaptureArea,
            2 => Cmd::CaptureScreen,
            3 => Cmd::Settings,
            4 => Cmd::Quit,
            5 => Cmd::OpenFolder,
            _ => Cmd::None,
        }
    }
}

struct App {
    hwnd: HWND,
    cfg: Config,
    overlay: HWND,
    settings_open: bool,
    last_saved: Option<PathBuf>,
    modes: Vec<Mode>,
    icon_small: HICON,
    icon_big: HICON,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.borrow_mut().as_mut().map(f))
}

// ----- small Windows helpers ---------------------------------------------------------------

pub fn known_pictures_dir() -> Option<String> {
    unsafe {
        let mut p: windows_sys::core::PWSTR = null_mut();
        if SHGetKnownFolderPath(&FOLDERID_Pictures, 0, null_mut(), &mut p) != 0 || p.is_null() {
            return None;
        }
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
        CoTaskMemFree(p as *const _);
        Some(s)
    }
}

pub fn shell_open(target: &str) {
    let verb = wide("open");
    let t = wide(target);
    unsafe { ShellExecuteW(null_mut(), verb.as_ptr(), t.as_ptr(), null_mut(), null_mut(), SW_SHOWNORMAL) };
}

fn reveal_in_explorer(path: &Path) {
    let verb = wide("open");
    let exe = wide("explorer.exe");
    let args = wide(&format!("/select,\"{}\"", path.display()));
    unsafe { ShellExecuteW(null_mut(), verb.as_ptr(), exe.as_ptr(), args.as_ptr(), null_mut(), SW_SHOWNORMAL) };
}

pub fn app_icon(big: bool) -> HICON {
    with(|a| if big { a.icon_big } else { a.icon_small }).unwrap_or(null_mut())
}

fn exe_path() -> String {
    let mut buf = vec![0u16; 4096];
    let n = unsafe { GetModuleFileNameW(null_mut(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
    String::from_utf16_lossy(&buf[..n])
}

pub fn startup_enabled() -> bool {
    unsafe {
        let mut key: HKEY = null_mut();
        let sub = wide(RUN_KEY);
        if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_QUERY_VALUE, &mut key) != 0 {
            return false;
        }
        let name = wide(RUN_VALUE);
        let ok = RegQueryValueExW(key, name.as_ptr(), null_mut(), null_mut(), null_mut(), null_mut()) == 0;
        RegCloseKey(key);
        ok
    }
}

pub fn set_startup(on: bool) {
    unsafe {
        let mut key: HKEY = null_mut();
        let sub = wide(RUN_KEY);
        if RegCreateKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, null_mut(), 0, KEY_SET_VALUE, null_mut(), &mut key, null_mut())
            != 0
        {
            return;
        }
        let name = wide(RUN_VALUE);
        if on {
            let value = wide(&format!("\"{}\" --background", exe_path()));
            RegSetValueExW(key, name.as_ptr(), 0, REG_SZ, value.as_ptr() as *const u8, (value.len() * 2) as u32);
        } else {
            RegDeleteValueW(key, name.as_ptr());
        }
        RegCloseKey(key);
    }
}

fn trim_memory() {
    unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX) };
}

// ----- tray ----------------------------------------------------------------------------------

fn tray_data(a: &App) -> NOTIFYICONDATAW {
    let mut nid: NOTIFYICONDATAW = unsafe { zeroed() };
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = a.hwnd;
    nid.uID = 1;
    nid
}

fn tray_add() {
    with(|a| unsafe {
        let mut nid = tray_data(a);
        nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
        nid.uCallbackMessage = WM_TRAY;
        nid.hIcon = a.icon_small;
        let key = a.cfg.key(Act::CaptureArea);
        let tip = if key.is_none() { "Snapmark".to_string() } else { format!("Snapmark - press {} to capture", key.short()) };
        copy_wide(&mut nid.szTip, &tip);
        Shell_NotifyIconW(NIM_DELETE, &nid);
        Shell_NotifyIconW(NIM_ADD, &nid);
        nid.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        Shell_NotifyIconW(NIM_SETVERSION, &nid);
    });
}

fn tray_remove() {
    with(|a| unsafe {
        let nid = tray_data(a);
        Shell_NotifyIconW(NIM_DELETE, &nid);
    });
}

fn notify(title: &str, text: &str) {
    with(|a| unsafe {
        let mut nid = tray_data(a);
        nid.uFlags = NIF_INFO;
        copy_wide(&mut nid.szInfoTitle, title);
        copy_wide(&mut nid.szInfo, text);
        nid.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON | NIIF_NOSOUND;
        nid.hBalloonIcon = a.icon_big;
        Shell_NotifyIconW(NIM_MODIFY, &nid);
    });
}

const ID_CAPTURE: usize = 101;
const ID_SCREEN: usize = 102;
const ID_FOLDER: usize = 103;
const ID_SETTINGS: usize = 104;
const ID_QUIT: usize = 105;

fn tray_menu(hwnd: HWND, x: i32, y: i32) {
    let (area, screen) = with(|a| (a.cfg.key(Act::CaptureArea), a.cfg.key(Act::CaptureScreen))).unwrap();
    let item = |label: &str, key: crate::config::Hotkey| {
        if key.is_none() {
            wide(label)
        } else {
            wide(&format!("{}\t{}", label, key.short()))
        }
    };
    unsafe {
        let m = CreatePopupMenu();
        AppendMenuW(m, MF_STRING, ID_CAPTURE, item("Capture area", area).as_ptr());
        AppendMenuW(m, MF_STRING, ID_SCREEN, item("Capture full screen", screen).as_ptr());
        AppendMenuW(m, MF_SEPARATOR, 0, null_mut());
        AppendMenuW(m, MF_STRING, ID_FOLDER, wide("Open screenshots folder").as_ptr());
        AppendMenuW(m, MF_STRING, ID_SETTINGS, wide("Settings...").as_ptr());
        AppendMenuW(m, MF_SEPARATOR, 0, null_mut());
        AppendMenuW(m, MF_STRING, ID_QUIT, wide("Quit Snapmark").as_ptr());
        SetMenuDefaultItem(m, ID_CAPTURE as u32, 0);
        SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, x, y, 0, hwnd, null_mut()) as usize;
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(m);
        match cmd {
            ID_CAPTURE | ID_SCREEN => {
                Sleep(200); // let the menu fade out before taking the picture
                run_cmd(if cmd == ID_CAPTURE { Cmd::CaptureArea } else { Cmd::CaptureScreen });
            }
            ID_FOLDER => run_cmd(Cmd::OpenFolder),
            ID_SETTINGS => run_cmd(Cmd::Settings),
            ID_QUIT => run_cmd(Cmd::Quit),
            _ => {}
        }
    }
}

// ----- commands ------------------------------------------------------------------------------

fn apply_hotkeys() -> Vec<Mode> {
    let (hwnd, area, screen) = with(|a| (a.hwnd, a.cfg.key(Act::CaptureArea), a.cfg.key(Act::CaptureScreen))).unwrap();
    let modes = hotkeys::apply(hwnd, &[(HK_AREA, area), (HK_SCREEN, screen)]);
    with(|a| a.modes = modes.clone());
    modes
}

fn hotkey_status() -> String {
    with(|a| {
        let mut notes = Vec::new();
        for (i, act) in [Act::CaptureArea, Act::CaptureScreen].iter().enumerate() {
            let key = a.cfg.key(*act);
            let k = key.short();
            match a.modes.get(i) {
                Some(Mode::Hooked) if key.vk != 0x2C => notes.push(format!("{}: another app also wants it, Snapmark takes it first.", k)),
                Some(Mode::Failed) => notes.push(format!("{}: could not be set, choose another.", k)),
                _ => {}
            }
        }
        if notes.is_empty() {
            "Capture shortcuts are active.".to_string()
        } else {
            notes.join(" ")
        }
    })
    .unwrap_or_default()
}

fn capture_area() {
    let Some((hwnd, cfg, busy)) = with(|a| (a.hwnd, a.cfg.clone(), !a.overlay.is_null())) else { return };
    if busy {
        return;
    }
    let ov = overlay::open(hwnd, &cfg);
    with(|a| a.overlay = ov);
    if ov.is_null() {
        notify("Snapmark", "Couldn't capture the screen.");
    }
}

fn capture_screen() {
    let (x, y) = capture::cursor_pos();
    let mon = capture::monitors().into_iter().find(|m| m.rect.contains(x, y)).map(|m| m.rect).unwrap_or_else(capture::virtual_rect);
    let Some(d) = capture::capture(mon) else { return };
    let img = Image::from_dib(&d);
    drop(d);
    let hwnd = with(|a| a.hwnd).unwrap();
    export::copy_to_clipboard(hwnd, &img);
    save_to_folder(&img, true);
    trim_memory();
}

fn save_to_folder(img: &Image, announce: bool) {
    let (dir, notify_on) = with(|a| (a.cfg.save_dir.clone(), a.cfg.notify_on_save)).unwrap();
    let path = export::unique_path(Path::new(&dir));
    match export::save_png(&path, img) {
        Ok(()) => {
            with(|a| a.last_saved = Some(path.clone()));
            if announce && notify_on {
                let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                notify("Screenshot saved", &format!("{}\nClick to show it in its folder.", name));
            }
        }
        Err(e) => notify("Couldn't save the screenshot", &format!("{}\n{}", dir, e)),
    }
}

fn overlay_done() {
    let out = overlay::take_outcome();
    let hwnd = with(|a| {
        a.overlay = null_mut();
        a.hwnd
    })
    .unwrap();
    if let Some(o) = out {
        with(|a| {
            if a.cfg.color != o.color || a.cfg.size != o.size {
                a.cfg.color = o.color;
                a.cfg.size = o.size;
                let _ = a.cfg.save();
            }
        });
        if let Some((act, img)) = o.action {
            match act {
                Act::Copy => {
                    export::copy_to_clipboard(hwnd, &img);
                    if with(|a| a.cfg.autosave_on_copy).unwrap_or(false) {
                        save_to_folder(&img, false);
                    }
                }
                Act::Save => save_to_folder(&img, true),
                Act::SaveAs => {
                    let dir = with(|a| a.cfg.save_dir.clone()).unwrap();
                    let _ = std::fs::create_dir_all(&dir);
                    if let Some(p) = export::save_as_dialog(hwnd, &dir) {
                        match export::save_png(&p, &img) {
                            Ok(()) => {
                                with(|a| a.last_saved = Some(p.clone()));
                            }
                            Err(e) => notify("Couldn't save the screenshot", &e.to_string()),
                        }
                    }
                }
                _ => {}
            }
        }
    }
    trim_memory();
}

fn open_settings() {
    let Some((hwnd, cfg, open)) = with(|a| (a.hwnd, a.cfg.clone(), a.settings_open)) else { return };
    if open {
        return;
    }
    with(|a| a.settings_open = true);
    let status = hotkey_status();
    let res = settings::show(hwnd, &cfg, startup_enabled(), status);
    with(|a| a.settings_open = false);
    if let Some(r) = res {
        with(|a| a.cfg = r.cfg.clone());
        if let Err(e) = r.cfg.save() {
            notify("Couldn't save settings", &e.to_string());
        }
        if r.startup != startup_enabled() {
            set_startup(r.startup);
        }
        let modes = apply_hotkeys();
        tray_add();
        if modes.contains(&Mode::Failed) {
            notify("Shortcut not available", "One of your capture shortcuts couldn't be set. Open Settings to pick another.");
        }
    }
}

fn run_cmd(cmd: Cmd) {
    match cmd {
        Cmd::CaptureArea => capture_area(),
        Cmd::CaptureScreen => capture_screen(),
        Cmd::Settings => open_settings(),
        Cmd::OpenFolder => {
            let dir = with(|a| a.cfg.save_dir.clone()).unwrap();
            let _ = std::fs::create_dir_all(&dir);
            shell_open(&dir);
        }
        Cmd::Quit => {
            if let Some(h) = with(|a| a.hwnd) {
                unsafe { DestroyWindow(h) };
            }
        }
        Cmd::None => {}
    }
}

unsafe extern "system" fn main_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_HOTKEY => {
            match wp as i32 {
                HK_AREA => capture_area(),
                HK_SCREEN => capture_screen(),
                _ => {}
            }
            0
        }
        WM_TRAY => {
            match (lp & 0xFFFF) as u32 {
                NIN_SELECT | NIN_KEYSELECT => capture_area(),
                WM_CONTEXTMENU => tray_menu(hwnd, x_of(wp as isize), y_of(wp as isize)),
                NIN_BALLOONUSERCLICK => {
                    if let Some(p) = with(|a| a.last_saved.clone()).flatten() {
                        reveal_in_explorer(&p);
                    }
                }
                _ => {}
            }
            0
        }
        WM_COMMAND_LINE => {
            run_cmd(Cmd::from_code(wp));
            0
        }
        WM_OVERLAY_DONE => {
            overlay_done();
            0
        }
        WM_ENDSESSION => {
            if wp != 0 {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            tray_remove();
            hotkeys::shutdown(hwnd, &[HK_AREA, HK_SCREEN]);
            PostQuitMessage(0);
            0
        }
        m if m != 0 && m == TASKBAR_CREATED.load(Ordering::Relaxed) => {
            tray_add();
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn load_icon(lim: i32) -> HICON {
    let mut h: HICON = null_mut();
    unsafe { LoadIconMetric(GetModuleHandleW(null_mut()), 1 as *const u16, lim, &mut h) };
    h
}

/// If Snapmark is already running, hand the command to it and return true.
fn forward_to_running(cmd: Cmd, background: bool) -> bool {
    unsafe {
        let name = wide("Local\\Snapmark.SingleInstance");
        let m = CreateMutexW(null_mut(), 0, name.as_ptr());
        if GetLastError() != ERROR_ALREADY_EXISTS {
            let _ = m; // the handle stays open for the life of this process
            return false;
        }
        CloseHandle(m);
        let cls = wide(MAIN_CLASS);
        let existing = FindWindowW(cls.as_ptr(), null_mut());
        if existing.is_null() {
            return true;
        }
        let fwd = if cmd == Cmd::None && !background { Cmd::Settings } else { cmd };
        if fwd == Cmd::None {
            return true;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(existing, &mut pid);
        AllowSetForegroundWindow(pid);
        PostMessageW(existing, WM_COMMAND_LINE, fwd.code(), 0);
        if fwd == Cmd::Quit && pid != 0 {
            // Wait so an installer can replace the program file right after.
            let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if !h.is_null() {
                WaitForSingleObject(h, 5000);
                CloseHandle(h);
            }
        }
        true
    }
}

pub fn main(cmd: Cmd, background: bool) {
    if forward_to_running(cmd, background) || cmd == Cmd::Quit {
        return;
    }
    unsafe {
        CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED as u32);
        let icc = INITCOMMONCONTROLSEX { dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_STANDARD_CLASSES };
        InitCommonControlsEx(&icc);
        let gdip_token = gdip::startup();
        TASKBAR_CREATED.store(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()), Ordering::Relaxed);

        let hinst = GetModuleHandleW(null_mut());
        let cls = wide(MAIN_CLASS);
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(main_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null_mut(),
            lpszClassName: cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc);
        let title = wide("Snapmark");
        let hwnd = CreateWindowExW(0, cls.as_ptr(), title.as_ptr(), WS_OVERLAPPED, 0, 0, 0, 0, null_mut(), null_mut(), hinst, null_mut());
        if hwnd.is_null() {
            return;
        }
        let first_run = !crate::config::config_dir().join("settings.ini").exists();
        let cfg = Config::load();
        if first_run {
            let _ = cfg.save();
        }
        APP.with(|a| {
            *a.borrow_mut() = Some(App {
                hwnd,
                cfg,
                overlay: null_mut(),
                settings_open: false,
                last_saved: None,
                modes: Vec::new(),
                icon_small: load_icon(LIM_SMALL),
                icon_big: load_icon(LIM_LARGE),
            })
        });
        tray_add();
        let modes = apply_hotkeys();
        let key = with(|a| a.cfg.key(Act::CaptureArea).short()).unwrap_or_default();
        if modes.contains(&Mode::Failed) {
            notify("Shortcut not available", "One of your capture shortcuts couldn't be set. Right-click the tray icon and open Settings to pick another.");
        } else if !background && cmd == Cmd::None {
            notify("Snapmark is running", &format!("Press {} to capture. Right-click the tray icon for settings.", key));
        }
        if cmd != Cmd::None {
            PostMessageW(hwnd, WM_COMMAND_LINE, cmd.code(), 0);
        }
        trim_memory();

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        APP.with(|a| a.borrow_mut().take());
        gdip::shutdown(gdip_token);
    }
}
