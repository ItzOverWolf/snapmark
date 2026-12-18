# Snapmark

A small, fast screenshot tool for Windows, written in Rust. It sits in the tray, and when you
press **Print Screen** you drag over what you want, draw on it, and copy or save it.

- About 2 MB of memory while idle, a single ~420 KB exe, no runtime to install
- Drag to select, or click a window to capture just that window
- Tools: pen, line, arrow, rectangle, ellipse, marker, text, pixelate; 12 colors and sizes
- Copy (Enter or Ctrl+C), save straight to a folder (Ctrl+S), or Save as (Ctrl+Shift+S)
- Every shortcut can be changed in Settings
- Works across multiple monitors with different scaling

## Install

Download `Snapmark-Setup-<version>.exe` from the latest
[release](../../releases/latest) and run it. It installs for your user only (no admin prompt)
and can start Snapmark with Windows.

Windows may show "Windows protected your PC" because the installer isn't code-signed:
click **More info → Run anyway**.

## Using it

| Do this | To |
|---|---|
| **Print Screen** (or click the tray icon) | Start a capture |
| **Shift + Print Screen** | Save + copy the whole screen right away |
| Drag | Select an area |
| Click | Select the window under the cursor |
| Drag the edges / inside the selection | Resize / move it (Select tool) |
| Arrow keys (Shift for 10 px) | Nudge the selection |
| Ctrl + A | Select the whole monitor |
| V P L A R E M T B | Select, Pen, Line, Arrow, Rectangle, Ellipse, Marker, Text, Pixelate |
| Shift while drawing | Straight 45° lines, perfect squares and circles |
| Mouse wheel or [ and ] | Thinner / thicker (and text size) |
| Ctrl + Z / Ctrl + Y | Undo / redo |
| Enter, Ctrl + C, or double-click | Copy and close |
| Ctrl + S | Save to your screenshots folder |
| Ctrl + Shift + S | Save as... |
| Esc or right-click | Close |

Right-click the tray icon for **Settings** (shortcuts, save folder, start with Windows) and
**Open screenshots folder**. Settings are stored in `%APPDATA%\Snapmark\settings.ini`.

Screenshots are saved to `Pictures\Screenshots` by default.

## Build from source

Needs [Rust](https://rustup.rs) and, for the installer, Inno Setup
(`winget install JRSoftware.InnoSetup`).

```powershell
.\build.ps1        # builds the exe and dist\Snapmark-Setup-<version>.exe
```

`cargo run -- --capture` starts it and opens a capture right away.
Other flags: `--capture-screen`, `--settings`, `--quit`, `--background`.

## Releasing a new version

Bump `version` in `Cargo.toml` (and `res/app.rc`), commit, then:

```powershell
git tag v1.0.1
git push origin v1.0.1
```

The **Build installer** GitHub Action builds the installer and attaches it to that release.
