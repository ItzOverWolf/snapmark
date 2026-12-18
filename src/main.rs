//! Snapmark: a lean screenshot tool for Windows. Sits in the tray; press a shortcut,
//! drag over what you want, draw on it, then copy or save.

#![windows_subsystem = "windows"]

mod app;
mod capture;
mod config;
mod export;
mod gdip;
mod hotkeys;
mod overlay;
mod settings;
mod util;

use app::Cmd;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    #[cfg(debug_assertions)]
    if args.first().map(|a| a == "--selftest").unwrap_or(false) {
        let dir = args.get(1).cloned().unwrap_or_else(|| "selftest".into());
        let token = gdip::startup();
        overlay::selftest(std::path::Path::new(&dir));
        gdip::shutdown(token);
        return;
    }

    let mut cmd = Cmd::None;
    let mut background = false;
    for a in &args {
        match a.as_str() {
            "--capture" => cmd = Cmd::CaptureArea,
            "--capture-screen" => cmd = Cmd::CaptureScreen,
            "--settings" => cmd = Cmd::Settings,
            "--quit" => cmd = Cmd::Quit,
            "--background" => background = true,
            _ => {}
        }
    }
    app::main(cmd, background);
}
