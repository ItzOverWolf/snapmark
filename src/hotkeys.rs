//! Global shortcuts. Most are registered with RegisterHotKey. Print Screen combinations,
//! and anything another program already owns, go through a low-level keyboard hook on its
//! own thread instead: the hook sees the key before Windows does, so Windows' own
//! "Print Screen opens Snipping Tool" setting can't steal it (this is how Lightshot does it).

use std::ptr::null_mut;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::sync::Mutex;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::config::Hotkey;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Off,
    Registered,
    Hooked,
    Failed,
}

static MAIN: AtomicIsize = AtomicIsize::new(0);
static HOOKED: Mutex<Vec<(Hotkey, i32)>> = Mutex::new(Vec::new());
static HOOK_THREAD: AtomicU32 = AtomicU32::new(0);
static SWALLOWED: AtomicU32 = AtomicU32::new(0);

fn current_mods() -> u32 {
    let down = |vk: u16| unsafe { GetAsyncKeyState(vk as i32) } < 0;
    let mut m = 0;
    if down(VK_CONTROL) {
        m |= MOD_CONTROL;
    }
    if down(VK_MENU) {
        m |= MOD_ALT;
    }
    if down(VK_SHIFT) {
        m |= MOD_SHIFT;
    }
    if down(VK_LWIN) || down(VK_RWIN) {
        m |= MOD_WIN;
    }
    m
}

unsafe extern "system" fn ll_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 {
        let kb = &*(lp as *const KBDLLHOOKSTRUCT);
        let vk = kb.vkCode;
        let down = wp == WM_KEYDOWN as usize || wp == WM_SYSKEYDOWN as usize;
        if !down {
            if vk != 0 && SWALLOWED.load(Ordering::Relaxed) == vk {
                SWALLOWED.store(0, Ordering::Relaxed);
                return 1;
            }
        } else {
            if SWALLOWED.load(Ordering::Relaxed) == vk {
                return 1; // auto-repeat of a key we already acted on
            }
            let mods = current_mods();
            let hit = HOOKED.lock().ok().and_then(|v| v.iter().find(|(h, _)| h.vk == vk && h.mods == mods).map(|(_, id)| *id));
            if let Some(id) = hit {
                SWALLOWED.store(vk, Ordering::Relaxed);
                PostMessageW(MAIN.load(Ordering::Relaxed) as HWND, WM_HOTKEY, id as usize, 0);
                return 1;
            }
        }
    }
    CallNextHookEx(null_mut(), code, wp, lp)
}

fn start_hook_thread() {
    if HOOK_THREAD.load(Ordering::SeqCst) != 0 {
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || unsafe {
        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_proc), GetModuleHandleW(null_mut()), 0);
        let _ = tx.send(if hook.is_null() { 0 } else { GetCurrentThreadId() });
        if hook.is_null() {
            return;
        }
        let mut msg = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        UnhookWindowsHookEx(hook);
    });
    let tid = rx.recv().unwrap_or(0);
    HOOK_THREAD.store(tid, Ordering::SeqCst);
}

fn stop_hook_thread() {
    let tid = HOOK_THREAD.swap(0, Ordering::SeqCst);
    if tid != 0 {
        unsafe { PostThreadMessageW(tid, WM_QUIT, 0, 0) };
    }
}

/// (Re)binds the global shortcuts. `keys` pairs each shortcut with the WM_HOTKEY id to send.
/// Returns how each one ended up being bound.
pub fn apply(hwnd: HWND, keys: &[(i32, Hotkey)]) -> Vec<Mode> {
    MAIN.store(hwnd as isize, Ordering::Relaxed);
    let mut modes = Vec::new();
    let mut hooked = Vec::new();
    unsafe {
        for (id, _) in keys {
            UnregisterHotKey(hwnd, *id);
        }
        for (id, hk) in keys {
            if hk.is_none() {
                modes.push(Mode::Off);
            } else if hk.vk != VK_SNAPSHOT as u32 && RegisterHotKey(hwnd, *id, hk.mods | MOD_NOREPEAT, hk.vk) != 0 {
                modes.push(Mode::Registered);
            } else {
                hooked.push((*hk, *id));
                modes.push(Mode::Hooked);
            }
        }
    }
    let need_hook = !hooked.is_empty();
    if let Ok(mut v) = HOOKED.lock() {
        *v = hooked;
    }
    if need_hook {
        start_hook_thread();
        if HOOK_THREAD.load(Ordering::SeqCst) == 0 {
            for m in modes.iter_mut() {
                if *m == Mode::Hooked {
                    *m = Mode::Failed;
                }
            }
        }
    } else {
        stop_hook_thread();
    }
    modes
}

pub fn shutdown(hwnd: HWND, ids: &[i32]) {
    unsafe {
        for id in ids {
            UnregisterHotKey(hwnd, *id);
        }
    }
    stop_hook_thread();
}
