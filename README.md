# SleipnirCapture

SleipnirCapture is a portable Windows x64 screenshot tool. Capture a region, draw directly on it, then paste the result into another app, save it as a PNG, or send it to an external editor.

## Quick start

1. Run `SleipnirCapture.exe`. Click its notification-area icon or press **Alt+F2**.
2. Drag to select a region of the frozen desktop. The magnifier shows the cursor's physical desktop coordinates and the original pixel's RGB value.
3. Release the mouse to open the annotation overlay. Drag the dashed outline to move the crop, or use a thick edge or corner handle to resize it. The crop continues to use the frozen desktop. Existing annotations stay anchored to their original screen positions.
4. Draw inside the outline. Each finished stroke, crop adjustment, or Undo updates the clipboard.
5. Switch to the destination app and press **Ctrl+V**. Switching away or choosing **Close** dismisses the overlay. To write a file, use the toolbar's **Save** button or **Ctrl+S**. A successful save closes the overlay. Cancel the dialog to keep editing.

The clipboard, PNG, and external editor receive the cropped image with its committed annotations. The selection outline, handles, magnifier and toolbar are UI overlays.

## Controls

| Shortcut | Action |
| --- | --- |
| Alt+F2 | Start capture. Configurable globally. |
| Alt+1 / Alt+2 / Alt+3 / Alt+4 | Ellipse / Rectangle / Arrow / Pen |
| Alt+5 | Mosaic. Drag a rectangular area to pixelate it. |
| C | Open the current tool's style menu |
| E | Send the current annotated crop to an external editor |
| Ctrl+Z | Undo the last annotation |
| Ctrl+S | Save a PNG |
| Esc | Cancel selection or close annotation |

Hover over a toolbar icon to see its action and shortcut. Click the color swatch, width or opacity to edit that property directly. Right-click a tool to open its complete style menu.

For Mosaic, click **Block size** to adjust the pixel blocks. The default is 12 px.

Right-click the notification-area icon for **Config**, **Auto start when Windows start**, **About**, and **Exit**. The startup item creates or removes a shortcut in your Windows Startup folder and shows a check mark when that shortcut exists. **About** shows the current capture shortcut.

## Configuration

The app reads `config.toml` and `state.toml` from the folder containing the EXE. Use a writable folder so the app can create the config and remember your tools. **Config** creates the default file if necessary and opens it in Notepad.

```toml
hotkey = "Alt+F2"

[editor]
path = ""

[save]
directory = ""
filename_pattern = "yyyy-MM-dd-HHmmss.png"

[appearance]
dim_percent = 75
theme = "dark"
outline_px = 3

[pen]
color = "#F5233E"
width = 3
opacity = 100
```

| Setting | Values |
| --- | --- |
| `hotkey` | Combine modifiers such as `Ctrl`, `Shift`, `Alt` or `Win` with a letter, digit or F1–F24. Put it above the TOML sections. |
| `appearance.dim_percent` | 0–100. Zero keeps the original brightness and 100 makes the dimmed area black. |
| `appearance.theme` | `dark`, `light` or `grey` for the toolbar. |
| `appearance.outline_px` | 1–12 physical pixels. |
| `ellipse`, `rectangle`, `arrow`, `pen` | Each section accepts a `#RRGGBB` color, a width of 1–32 pixels, and an opacity of 1–100. |
| `mosaic.width` | Mosaic block size in pixels, from 2 to 32. |
| `save.directory` | Initial folder for Save As. Empty uses Windows Pictures. Relative paths resolve from the EXE's folder. Custom folders must already exist. |
| `save.filename_pattern` | Initial PNG filename for Save As. See the tokens below. |

Filename tokens use local time. `yyyy` is the year, `MM` the month, `dd` the day, `HH` the 24-hour hour, `mm` the minute, and `ss` the second. Tokens are case-sensitive. Other characters are literal. For example, `yyyy-MM-dd-HHmmss.png` produces `2026-11-28-143507.png`.

Saving automatically reloads the config. A valid new hotkey becomes active after reload, and appearance changes take effect on the next capture. If the file cannot be parsed or Windows rejects the new hotkey, the current settings stay active.

`state.toml` remembers the last tool and styles used to draw. Remembered styles take precedence over the configured tool defaults. To restore those defaults, close the app and rename `state.toml` before launching it again.

### External editor

With `editor.path` empty or omitted, pressing **E** opens Windows Paint (`mspaint.exe`). To use FastStone Capture or another editor, set its executable path.

```toml
[editor]
path = 'D:\Tools\FastStone Capture\FSCapture.exe'
```

Relative paths resolve from the SleipnirCapture EXE's directory. The editor receives a PNG path as its first argument. A successful handoff leaves the PNG in a SleipnirCapture subdirectory of the Windows temporary folder.

## Build and test

Use stable Rust with the `x86_64-pc-windows-msvc` toolchain, MSVC C++ build tools, and the Windows SDK. Run these commands from an x64 developer terminal with `rc.exe` on PATH.

```powershell
cargo build --release --locked
cargo fmt --check
cargo test --locked
```

The release executable is `target\release\SleipnirCapture.exe`. The x64 MSVC Cargo config links the C runtime statically. If a previous copy is running from the build output, exit it from the notification area before rebuilding.

The tests cover image encoding, opacity blending, selection geometry, and settings. For a manual check, capture and draw, switch away and paste, move and resize a crop, save a PNG, and save a changed config while the app is running.

## Portable Rust core

The `sleipnir_capture` library contains crop geometry, annotation history, image
effects, PNG encoding, and configuration parsing. Run `cargo test --lib --locked`
to exercise the core independently of desktop integration. On a Linux host it
uses the native Rust toolchain without the Windows SDK.

The desktop application currently ships for Windows. The Windows event loop,
capture backend, drawing, clipboard, and system integration live in
`src/windows/`. See the [architecture guide](docs/architecture.md) for the
boundary a future desktop backend will use.

## Project layout

| Path | Purpose |
| --- | --- |
| [`src/`](src/) | Rust application code and embedded Windows icon assets |
| [`build.rs`](build.rs) | Compiles and links the Windows icon resource |
| [`docs/architecture.md`](docs/architecture.md) | Runtime design, image lifecycle, and file-by-file Rust guide |
| [`site/`](site/) | Static download page and assets |
| `site-hosting/dist/` | Website deployment tree managed separately |
| `SleipnirCapture-website/` and `SleipnirCapture-website.zip` | Website export and its ZIP package |
| `target/` | Local Cargo output. Keep any runtime TOML files before cleaning it. |
| `previous-settings/` | Local backups from older builds, when present |
