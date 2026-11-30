# SleipnirCapture architecture

[Back to README](../README.md)

## Platform boundary

The `sleipnir_capture` library owns pixel operations, crop geometry, annotation
history, PNG encoding, and TOML settings. It accepts plain Rust values for
pixels, mouse coordinates, hotkeys, and local date and time. Each desktop
backend supplies those values and decides how to display the image and how to
publish it. The Windows backend also resolves the default Pictures folder and
editor, opens native dialogs, and watches for changes to the config file.

The executable selects the desktop backend at compile time. Cargo selects
`windows-sys` for Windows and `x11rb` for Linux. The build script links the icon only
into the Windows MSVC executable. Run `cargo test --lib --locked` to exercise the
shared code independently of desktop integration.

## Windows runtime model

The Windows backend uses one Win32 UI thread. A hidden host window owns the notification-area icon, global hotkey, config change notifications and timers. A separate popup displays the current capture. Native callbacks put input and host events into a queue. The app drains that queue outside the callbacks and updates the session model. Painting reads the model through thread-local state.

```mermaid
flowchart LR
    A["Tray click or global hotkey"] --> B["Capture virtual desktop with GDI"]
    B --> C["Selection popup: dimmed image, crop preview and magnifier"]
    C --> D["Annotation popup: crop, handles and toolbar"]
    D --> E["Committed crop published to clipboard"]
    D --> F["PNG save or external editor handoff"]
    D --> G["Close or focus loss"]
    G --> H["Release session data and schedule idle trim"]
```

## Rust file responsibilities

| File | Responsibilities | Entry points |
| --- | --- | --- |
| [`src/main.rs`](../src/main.rs) | Desktop entry point and target selection. | `main` |
| [`src/lib.rs`](../src/lib.rs) | Exposes the shared annotation, image, and settings modules. | `sleipnir_capture` |
| [`src/annotation.rs`](../src/annotation.rs) | Owns the editable crop, live stroke, resize handles, and Undo history. Reframes the crop against the frozen image provided by the desktop backend. | `Annotation::from_selection`, `commit`, `preview`, `finish_reframe`, `undo` |
| [`src/image.rs`](../src/image.rs) | Pixel and geometry operations. Defines `Point`, `Rect`, `Image`, `Tool`, `Style` and `Stroke`. Crops and dims images, writes PNG rows, and rasterizes strokes through an antialiased coverage mask. | `Image::crop`, `Image::dimmed`, `Image::write_png`, `Stroke::render`, `Mask::blend` |
| [`src/settings.rs`](../src/settings.rs) | TOML schema, portable hotkey values, filename formatting, configured paths, and the last-used state. | `Settings::load`, `Settings::reload`, `SaveOptions::filename`, `SavedState::write`, `ensure_config` |
| [`src/capture_ui.rs`](../src/capture_ui.rs) | Shared capture toolbar layout, icons, themes, and style options. | `Toolbar::new`, `Toolbar::action`, `Palette::new`, `icon` |
| [`src/windows/mod.rs`](../src/windows/mod.rs) | Win32 event loop, tray lifecycle, popup windows, input, editor handoff, config watching, and idle trimming. | `run`, `App::start_capture`, `input`, `mouse_up`, `close_overlay`, `host_proc`, `overlay_proc` |
| [`src/windows/overlay.rs`](../src/windows/overlay.rs) | Selection and annotation views over the shared model. Owns the frozen image and handles Windows monitor placement and painting. | `Overlay::finish_selection`, `Overlay::paint`, `AnnotationView` |
| [`src/windows/win.rs`](../src/windows/win.rs) | Win32 capture, DPI, keyboard mapping, GDI painting, clipping, clipboard, native dialogs, and system paths. | `capture`, `register_hotkey`, `publish_clipboard`, `PaintBuffer`, `png_destination` |
| [`build.rs`](../build.rs) | Build-time step for Windows MSVC. Runs the Windows SDK resource compiler on `src/sleipnir.rc`, tracks the resource and ICO as inputs, and links the resulting resource into the EXE. | `main` |

The EXE icon comes from `src/sleipnir.ico` via the resource script. The notification-area icon uses the embedded `src/sleipnir-tray.png`. Changing one asset does not replace the other.

## Coordinates and image ownership

Capture reads the virtual desktop into a top-down 32-bit BGRX image. The virtual desktop origin can be negative on multi-monitor systems. The app converts between screen coordinates, popup client coordinates, and pixels relative to the frozen image. Strokes are rendered in crop-local coordinates.

During selection, the dimmed copy and reusable GDI paint buffer compose the overlay before presenting it in one blit. Entering annotation drops those selection resources and keeps the original frozen image for later reframing. The annotation popup is shaped around the crop and toolbar. Stroke movement invalidates the crop area while the toolbar repaints independently.

Moving or resizing a crop updates its bounds in the frozen image, offsets stroke coordinates by the old-to-new crop origin delta, and replays them over a fresh crop. This preserves their original desktop positions. Undo removes the last stroke and uses the same rebuild path. The stroke mask blends each covered pixel once per stroke, including where a freehand stroke crosses itself.

The Mosaic tool uses the same undo history as the drawing tools. Each stroke stores its effect and width. Mosaic replaces pixels in the dragged rectangle with block averages from the composited image. Blur applies horizontal and vertical moving averages, using the width as the radius and clipping both passes to the rectangle and image bounds. The renderer uses the same stroke for preview and final compositing.

## Output and lifecycle

- **Clipboard.** The initial crop and each committed stroke, reframe or Undo produce a bottom-up `CF_DIB`. The host window owns the clipboard operation, so the image survives closure of the annotation popup. Uncommitted previews and UI overlays do not enter the output.
- **PNG and editor.** Both paths encode the committed crop with the same PNG code. Save As starts with the configured directory and a filename formatted with local time. The editor launch writes a temporary PNG and passes its path as the first argument.
- **Config.** Windows directory change notifications wake the event loop. A short debounce allows a save to settle, then the app compares the new text, validates it, and tries to register a changed hotkey before releasing the old registration. The active session keeps its appearance snapshot.
- **Idle.** Closing a capture drops the session images and schedules one working-set trim after 60 seconds. Starting another capture cancels it. The trim returns resident pages to Windows as available and does not change ownership of allocated Rust objects.
- **Startup.** The tray menu reflects the presence of the app shortcut in the current user's Windows Startup folder. The shortcut points to the current executable.

## Selecting where to make changes

Start with `annotation.rs` for crop moves, resize handles, strokes or Undo,
`image.rs` for rasterization and PNG pixels, and `settings.rs` for configuration
keys. Use `windows/mod.rs` for Windows input routing and window lifecycle,
`windows/overlay.rs` for toolbar and magnifier presentation, and
`windows/win.rs` for GDI, clipboard and native dialogs.

## Linux X11 runtime

`src/linux/mod.rs` owns the X11 event loop and maps root coordinates into the
shared annotation model. `display.rs` reads the root window, converts the
server's pixel format, and paints into pixmaps before presenting the frame. While
the user draws, the overlay copies just the crop and keeps the toolbar visible.
`src/capture_ui.rs` supplies both platforms with the toolbar layout, icon paths,
theme colors, and style choices. Linux draws it with `toolbar.rs` and handles
the palette and context menus in `menu.rs`.
`keys.rs` resolves the configured hotkey using the X11 keyboard map.
`clipboard.rs` serves PNG and BMP through X11 selections from a helper process
that can outlive the capture overlay. After one minute it drops the raw pixels
and any cached bitmap while retaining compressed PNG. `idle.rs` waits for X11
events or the one-shot deadline without periodic wakeups, and releases unused
heap pages on glibc. `output.rs` requests a file path through the
desktop portal with Zenity as a fallback, saves PNGs,
and opens configured editors. `tray.rs` connects to the X11 tray manager and
handles the notification-area menu.

## Frozen Wayland source

The experimental GTK editor remains in `src/linux/wayland.rs`. The release
build excludes this module and its GTK dependencies.
