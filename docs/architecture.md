# SleipnirCapture architecture

[Back to README](../README.md)

## Runtime model

The app uses one native Win32 UI thread. A hidden host window owns the notification-area icon, global hotkey, config change notifications and timers. A separate popup displays the current capture. Native callbacks put input and host events into a queue. The app drains that queue outside the callbacks and updates the session model. Painting reads the model through thread-local state.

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
| [`src/main.rs`](../src/main.rs) | Application coordinator. Registers the host and overlay classes, enforces single-instance startup, owns the event loop, hotkey and tray lifecycle, dispatches gestures and toolbar actions, and coordinates clipboard publication, saving, editor handoff, config reload and idle trimming. | `App::run`, `message_loop`, `start_capture`, `show_editor`, `input`, `mouse_up`, `close_overlay`, `host_proc`, `overlay_proc` |
| [`src/overlay.rs`](../src/overlay.rs) | Capture session model and UI. Owns the frozen image, selection and annotation phases, crop, live stroke and undo history. Computes magnifier placement, resize handles, toolbar geometry and themes, and paint order. | `Overlay::finish_selection`, `Overlay::paint`, `Annotation::commit`, `Annotation::undo`, `Annotation::reframe_to`, `Toolbar` |
| [`src/image.rs`](../src/image.rs) | Pixel and geometry operations. Defines `Point`, `Rect`, `Image`, `Tool`, `Style` and `Stroke`. Crops and dims images, writes PNG rows, and rasterizes strokes through an antialiased coverage mask. | `Image::crop`, `Image::dimmed`, `Image::write_png`, `Stroke::render`, `Mask::blend` |
| [`src/settings.rs`](../src/settings.rs) | TOML schema and defaults. Parses hotkeys, resolves the editor path, combines configured tool defaults with remembered styles, and writes the last-used state. | `Settings::load`, `Settings::reload`, `SavedState::record`, `SavedState::write`, `open_config` |
| [`src/win.rs`](../src/win.rs) | Win32 integration for DPI, monitors, virtual-desktop capture, GDI drawing and buffering, window clipping, clipboard, and native dialogs. | `capture`, `publish_clipboard`, `PaintBuffer`, `set_editor_region`, `png_destination`, `choose_color` |
| [`build.rs`](../build.rs) | Build-time step for Windows MSVC. Runs the Windows SDK resource compiler on `src/sleipnir.rc`, tracks the resource and ICO as inputs, and links the resulting resource into the EXE. | `main` |

The EXE icon comes from `src/sleipnir.ico` via the resource script. The notification-area icon uses the embedded `src/sleipnir-tray.png`. Changing one asset does not replace the other.

## Coordinates and image ownership

Capture reads the virtual desktop into a top-down 32-bit BGRX image. The virtual desktop origin can be negative on multi-monitor systems. The app converts between screen coordinates, popup client coordinates, and pixels relative to the frozen image. Strokes are rendered in crop-local coordinates.

During selection, the dimmed copy and reusable GDI paint buffer compose the overlay before presenting it in one blit. Entering annotation drops those selection resources and keeps the original frozen image for later reframing. The annotation popup is shaped around the crop and toolbar. Stroke movement invalidates the crop area while the toolbar repaints independently.

Moving or resizing a crop updates its bounds in the frozen image, offsets stroke coordinates by the old-to-new crop origin delta, and replays them over a fresh crop. This preserves their original desktop positions. Undo removes the last stroke and uses the same rebuild path. The stroke mask blends each covered pixel once per stroke, including where a freehand stroke crosses itself.

Mosaic uses the same history as the drawing tools. It replaces the pixels inside the dragged rectangle with block averages from the composited image. The tool's width controls the block size.

## Output and lifecycle

- **Clipboard.** The initial crop and each committed stroke, reframe or Undo produce a bottom-up `CF_DIB`. The host window owns the clipboard operation, so the image survives closure of the annotation popup. Uncommitted previews and UI overlays do not enter the output.
- **PNG and editor.** Both paths encode the committed crop with the same PNG code. Save As starts with the configured directory and a filename formatted with local time. The editor launch writes a temporary PNG and passes its path as the first argument.
- **Config.** Windows directory change notifications wake the event loop. A short debounce allows a save to settle, then the app compares the new text, validates it, and tries to register a changed hotkey before releasing the old registration. The active session keeps its appearance snapshot.
- **Idle.** Closing a capture drops the session images and schedules one working-set trim after 60 seconds. Starting another capture cancels it. The trim returns resident pages to Windows as available and does not change ownership of allocated Rust objects.
- **Startup.** The tray menu reflects the presence of the app shortcut in the current user's Windows Startup folder. The shortcut points to the current executable.

## Selecting where to make changes

Start with `main.rs` for key bindings, publishing rules and window lifecycle. Change `overlay.rs` for handles, crop interactions, tool layout and drawing previews. Change `image.rs` for rasterization or PNG pixels, `settings.rs` for configuration keys, and `win.rs` for platform-specific capture, clipboard, GDI or dialog behavior.
