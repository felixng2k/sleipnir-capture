mod ocr;
mod overlay;
mod win;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
    FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
};
use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::SetProcessWorkingSetSizeEx;
use windows_sys::Win32::System::Threading::{CreateMutexW, GetCurrentProcess};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use sleipnir_capture::annotation::FrameAction;
use sleipnir_capture::image::{self, Point, Rect, Tool};
use sleipnir_capture::ocr::Worker;
use sleipnir_capture::settings::Settings;

use crate::capture_ui::{Action, MOSAIC_WIDTHS, OPACITIES, StyleControl, WIDTHS};
use overlay::{Overlay, Phase};

const NAME: &str = "SleipnirCapture";
const OVERLAY_CLASS: &str = "SleipnirCapture.Overlay";
const TRAY_MESSAGE: u32 = WM_APP + 1;
const OCR_COMPLETE: u32 = WM_APP + 2;
const HOTKEY_ID: i32 = 1;
const NEXT_HOTKEY_ID: i32 = 2;
const IDLE_TRIM_TIMER: usize = 1;
const CONFIG_RELOAD_TIMER: usize = 2;
const CONFIG_RELOAD_MS: u32 = 200;
const IDLE_TRIM_MS: u32 = 60_000;
const TRAY_ID: u32 = 1;
const TRAY_ICON_PNG: &[u8] = include_bytes!("../sleipnir-tray.png");

// CreateIconFromResourceEx requires DWORD-aligned resource bytes.
#[repr(C, align(4))]
struct TrayIconResource([u8; TRAY_ICON_PNG.len()]);

static TRAY_ICON_RESOURCE: TrayIconResource =
    TrayIconResource(*include_bytes!("../sleipnir-tray.png"));
const CONFIG: u32 = 2;
const ABOUT: u32 = 3;
const EXIT: u32 = 4;
const STARTUP: u32 = 5;
const COLOR: u32 = 10;
const WIDTH: u32 = 100;
const OPACITY: u32 = 200;
const EFFECT: u32 = 400;

thread_local! {
    static VIEW: RefCell<Option<Overlay>> = const { RefCell::new(None) };
    static EVENTS: RefCell<VecDeque<Event>> = const { RefCell::new(VecDeque::new()) };
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
    static MODAL: Cell<bool> = const { Cell::new(false) };
}

enum Event {
    Capture,
    Hotkey(i32),
    ReloadConfig,
    IdleTrim,
    OcrComplete,
    TrayMenu,
    RestoreTray,
    Exit,
    DisplayChanged,
    Overlay(HWND, Input),
}

enum Input {
    Down(Point),
    Move(Point),
    Up(Point),
    Context(Point),
    Key(u32),
    LostMouse,
    Close,
}

enum MoveRedraw {
    None,
    Full,
    Reposition,
    Editor { area: Rect, exclude: Option<Rect> },
}

struct App {
    host: HWND,
    overlay: HWND,
    trim_due: Option<Instant>,
    config_watch: HANDLE,
    config_text: Option<String>,
    hotkey_id: Option<i32>,
    directory: PathBuf,
    settings: Settings,
    state_dirty: bool,
    palette: [COLORREF; 16],
    ocr_worker: Option<Worker>,
    ocr_pending: Option<u32>,
}

pub fn run() {
    win::enable_per_monitor_dpi();
    let mutex =
        unsafe { CreateMutexW(null(), 0, win::wide("Local\\SleipnirCapture.Tray").as_ptr()) };
    if mutex.is_null() {
        win::message_box(
            null_mut(),
            NAME,
            &io::Error::last_os_error().to_string(),
            MB_ICONERROR,
        );
        return;
    }
    let already_running = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if already_running {
        win::message_box(
            null_mut(),
            NAME,
            "SleipnirCapture is already running in the notification area.",
            MB_ICONINFORMATION,
        );
    } else if let Err(error) = App::run() {
        win::message_box(null_mut(), NAME, &error.to_string(), MB_ICONERROR);
    }
    unsafe { CloseHandle(mutex) };
}

impl App {
    fn run() -> io::Result<()> {
        let executable = std::env::current_exe()?;
        let directory = executable
            .parent()
            .ok_or_else(|| io::Error::other("Cannot locate the executable directory."))?
            .to_owned();
        let host = register_windows()?;
        let config_watch = unsafe {
            FindFirstChangeNotificationW(
                win::wide(&directory).as_ptr(),
                0,
                FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_LAST_WRITE
                    | FILE_NOTIFY_CHANGE_SIZE,
            )
        };
        let (settings, config_text) = Settings::load(&directory);
        let mut app = Self {
            host,
            overlay: null_mut(),
            trim_due: None,
            config_watch,
            config_text,
            hotkey_id: None,
            directory,
            settings,
            state_dirty: false,
            palette: [0; 16],
            ocr_worker: None,
            ocr_pending: None,
        };
        app.add_tray()?;
        if !win::register_hotkey(host, HOTKEY_ID, app.settings.hotkey) {
            app.notice(&format!(
                "{} is unavailable. Click the tray icon to capture.",
                app.settings.hotkey_name
            ));
        } else {
            app.hotkey_id = Some(HOTKEY_ID);
        }
        if !app.settings.warnings.is_empty() {
            app.notice(&app.settings.warnings.join("\n"));
        }
        if app.config_watch == INVALID_HANDLE_VALUE {
            app.notice("Could not watch config.toml. Restart SleipnirCapture after editing it.");
        }
        app.message_loop()
    }

    fn message_loop(&mut self) -> io::Result<()> {
        let mut message = MSG::default();
        loop {
            let count = u32::from(self.config_watch != INVALID_HANDLE_VALUE);
            let ready = unsafe {
                MsgWaitForMultipleObjectsEx(
                    count,
                    &self.config_watch,
                    u32::MAX,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                )
            };
            if ready == WAIT_FAILED {
                return Err(io::Error::last_os_error());
            }
            if count == 1 && ready == WAIT_OBJECT_0 {
                unsafe {
                    if FindNextChangeNotification(self.config_watch) == 0 {
                        FindCloseChangeNotification(self.config_watch);
                        self.config_watch = INVALID_HANDLE_VALUE;
                    }
                    SetTimer(self.host, CONFIG_RELOAD_TIMER, CONFIG_RELOAD_MS, None);
                }
            }
            unsafe {
                if PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    if message.message == WM_QUIT {
                        return Ok(());
                    }
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            while let Some(event) = EVENTS.with_borrow_mut(VecDeque::pop_front) {
                match event {
                    Event::Capture | Event::Hotkey(_) => {
                        if let Event::Hotkey(id) = event
                            && self.hotkey_id != Some(id)
                        {
                            continue;
                        }
                        if let Err(error) = self.start_capture() {
                            self.notice(&format!("Capture failed. {error}"));
                        }
                    }
                    Event::IdleTrim => self.trim_if_idle(),
                    Event::OcrComplete => self.finish_ocr(),
                    Event::ReloadConfig => self.reload_config(),
                    Event::TrayMenu => self.tray_menu(),
                    Event::RestoreTray => {
                        let _ = self.add_tray();
                    }
                    Event::Exit => return Ok(()),
                    Event::DisplayChanged => self.close_overlay(),
                    Event::Overlay(window, input) if window == self.overlay => self.input(input),
                    Event::Overlay(..) => {}
                }
            }
        }
    }

    fn reload_config(&mut self) {
        unsafe { KillTimer(self.host, CONFIG_RELOAD_TIMER) };
        let Ok(text) = fs::read_to_string(self.directory.join("config.toml")) else {
            return;
        };
        if self.config_text.as_ref() == Some(&text) {
            return;
        }
        let candidate = self.settings.reload(&text);
        self.config_text = Some(text);
        let next = match candidate {
            Ok(next) => next,
            Err(error) => {
                self.notice(&format!("Keeping previous settings. {error}"));
                return;
            }
        };
        if self.hotkey_id.is_none() || next.hotkey != self.settings.hotkey {
            let id = if self.hotkey_id == Some(HOTKEY_ID) {
                NEXT_HOTKEY_ID
            } else {
                HOTKEY_ID
            };
            unsafe {
                if !win::register_hotkey(self.host, id, next.hotkey) {
                    self.notice(&format!(
                        "{} is unavailable. Keeping previous settings.",
                        next.hotkey_name
                    ));
                    return;
                }
                if let Some(previous) = self.hotkey_id.replace(id) {
                    UnregisterHotKey(self.host, previous);
                }
            }
        }
        self.settings = next;
    }

    fn start_capture(&mut self) -> io::Result<()> {
        if !self.overlay.is_null() {
            return Ok(());
        }
        self.cancel_idle_trim();
        let screen = win::desktop();
        let image = win::capture(screen)?;
        let tool = self.settings.saved.tool.unwrap_or(Tool::Pen);
        let view = Overlay::new(
            screen,
            image,
            tool,
            self.settings.styles,
            self.settings.appearance,
            ocr::package(&self.directory).is_some(),
        );
        let window = create_popup(OVERLAY_CLASS, WS_EX_TOPMOST | WS_EX_TOOLWINDOW, screen)?;
        self.overlay = window;
        VIEW.set(Some(view));
        if let Err(error) = activate_popup(window) {
            self.close_overlay();
            return Err(error);
        }
        Ok(())
    }

    fn show_editor(&mut self) -> io::Result<()> {
        let (origin, bounds, frame, toolbar) = editor_layout();
        let editor = create_popup(
            OVERLAY_CLASS,
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            Rect {
                x: origin.x,
                y: origin.y,
                ..bounds
            },
        )?;
        if let Err(error) = win::set_editor_region(editor, bounds, frame, toolbar) {
            unsafe { DestroyWindow(editor) };
            return Err(error);
        }

        let selection_window = std::mem::replace(&mut self.overlay, editor);
        let result = activate_popup(editor);
        unsafe { DestroyWindow(selection_window) };
        result
    }

    fn reposition_editor(&mut self) {
        VIEW.with_borrow_mut(|view| {
            let view = view.as_mut().expect("open editor");
            if let Phase::Annotate(annotation) = &mut view.phase {
                annotation.refresh_toolbar(view.screen, view.ocr_available);
            }
        });
        let (origin, bounds, frame, toolbar) = editor_layout();
        let moved = unsafe {
            SetWindowPos(
                self.overlay,
                null_mut(),
                origin.x,
                origin.y,
                bounds.w,
                bounds.h,
                SWP_NOACTIVATE | SWP_NOZORDER,
            )
        } != 0;
        if !moved || win::set_editor_region(self.overlay, bounds, frame, toolbar).is_err() {
            self.close_overlay();
            self.notice("Could not reposition the annotation window.");
        }
    }

    fn input(&mut self, input: Input) {
        match input {
            Input::Close => self.close_overlay(),
            Input::LostMouse => {
                let (reposition, redraw) = VIEW.with_borrow_mut(|view| {
                    if let Some(view) = view {
                        match &mut view.phase {
                            Phase::Select { anchor, .. } => {
                                return (false, anchor.take().is_some());
                            }
                            Phase::Annotate(annotation) => {
                                let redraw =
                                    annotation.session.is_drawing() || annotation.pressed.is_some();
                                annotation.session.cancel_stroke();
                                annotation.pressed = None;
                                return (annotation.session.cancel_reframe(&view.frozen), redraw);
                            }
                        }
                    }
                    (false, false)
                });
                if reposition {
                    self.reposition_editor();
                }
                if redraw {
                    self.refresh_view();
                }
            }
            Input::Key(key) => {
                let ctrl = unsafe { GetKeyState(VK_CONTROL as i32) } < 0;
                if !ctrl && key == u32::from(b'E') {
                    self.open_editor();
                    return;
                }
                let action = match (ctrl, key) {
                    (_, 0x1B) => Some(Action::Close),
                    (true, 0x5A) => Some(Action::Undo),
                    (true, 0x53) => Some(Action::Save),
                    (false, 0x43) => Some(Action::Style(StyleControl::All)),
                    (false, 0x31..=0x35) => Some(Action::Tool(Tool::ALL[(key - 0x31) as usize])),
                    _ => None,
                };
                if let Some(action) = action {
                    self.action(action);
                }
            }
            Input::Down(point) => {
                let capture_mouse = VIEW.with_borrow_mut(|view| {
                    let Some(view) = view else { return false };
                    view.pointer = point;
                    match &mut view.phase {
                        Phase::Select { anchor, .. } => {
                            view.pointer = view.frozen.bounds().clamp(point);
                            *anchor = Some(view.pointer);
                        }
                        Phase::Annotate(annotation) => {
                            if annotation.toolbar.outer.contains(point) {
                                annotation.pressed = annotation.toolbar.action(point, view.tool);
                                return annotation.pressed.is_some();
                            }
                            if annotation.session.start_reframe(point) {
                                return true;
                            }
                            if !annotation.session.rect().contains(point) {
                                return false;
                            }
                            annotation.session.start_stroke(
                                point,
                                view.tool,
                                view.styles[view.tool.index()],
                            );
                        }
                    }
                    true
                });
                if capture_mouse {
                    unsafe { SetCapture(self.overlay) };
                }
                self.refresh_view();
            }
            Input::Move(point) => {
                let redraw = VIEW.with_borrow_mut(|view| {
                    let Some(view) = view else {
                        return MoveRedraw::None;
                    };
                    let previous = std::mem::replace(&mut view.pointer, point);
                    match &mut view.phase {
                        Phase::Select { .. } => {
                            view.pointer = view.frozen.bounds().clamp(point);
                            if view.pointer == previous {
                                MoveRedraw::None
                            } else {
                                MoveRedraw::Full
                            }
                        }
                        Phase::Annotate(annotation) => {
                            if annotation.session.preview_reframe(point, &view.frozen) {
                                return MoveRedraw::Reposition;
                            }
                            let bounds = annotation.window_bounds();
                            let client = |rect: Rect| Rect {
                                x: rect.x - bounds.x,
                                y: rect.y - bounds.y,
                                ..rect
                            };
                            let toolbar = client(annotation.toolbar.outer);
                            if annotation.session.has_live_stroke() && previous != point {
                                annotation.session.update_stroke(point);
                                MoveRedraw::Editor {
                                    area: client(annotation.session.rect()),
                                    exclude: Some(toolbar),
                                }
                            } else if !annotation.session.is_drawing()
                                && annotation.toolbar.action(previous, view.tool)
                                    != annotation.toolbar.action(point, view.tool)
                            {
                                MoveRedraw::Editor {
                                    area: toolbar,
                                    exclude: None,
                                }
                            } else {
                                MoveRedraw::None
                            }
                        }
                    }
                });
                match redraw {
                    MoveRedraw::None => {}
                    MoveRedraw::Full => self.refresh_view(),
                    MoveRedraw::Reposition => {
                        self.reposition_editor();
                        self.refresh_view();
                    }
                    MoveRedraw::Editor { area, exclude } => {
                        win::refresh_area(self.overlay, area, exclude)
                    }
                }
            }
            Input::Up(point) => self.mouse_up(point),
            Input::Context(point) => {
                let tool = VIEW.with_borrow(|view| {
                    let view = view.as_ref()?;
                    let Phase::Annotate(annotation) = &view.phase else {
                        return None;
                    };
                    match annotation.toolbar.action(point, view.tool) {
                        Some(Action::Tool(tool)) => Some(tool),
                        Some(Action::Style(_)) => Some(view.tool),
                        _ => None,
                    }
                });
                if let Some(tool) = tool {
                    self.edit_style(tool, StyleControl::All);
                }
            }
        }
    }

    fn mouse_up(&mut self, point: Point) {
        let mut selected = false;
        let mut reposition = false;
        let mut used = None;
        let mut action = None;
        VIEW.with_borrow_mut(|view| {
            let Some(view) = view else { return };
            view.pointer = point;
            match &mut view.phase {
                Phase::Select { anchor, .. } => {
                    view.pointer = view.frozen.bounds().clamp(point);
                    if let Some(start) = anchor.take() {
                        selected = view.finish_selection(start);
                    }
                }
                Phase::Annotate(annotation) => {
                    (_, reposition) = annotation.session.finish_reframe(point, &view.frozen);
                    used = annotation.session.commit(point);
                    action = annotation.pressed.take().filter(|pressed| {
                        annotation.toolbar.action(point, view.tool) == Some(*pressed)
                    });
                }
            }
        });
        unsafe {
            if GetCapture() == self.overlay {
                ReleaseCapture();
            }
        }
        if reposition {
            self.reposition_editor();
        }
        if let Some((tool, style)) = used {
            self.settings.saved.record(tool, style);
            self.settings.styles[tool.index()] = style;
            self.state_dirty = true;
        }
        if let Some(action) = action {
            self.action(action);
        }
        if selected {
            if let Err(error) = self.show_editor() {
                self.close_overlay();
                self.notice(&format!("Could not show the annotation window. {error}"));
            }
        } else {
            self.refresh_view();
        }
    }

    fn refresh_view(&self) {
        if self.overlay.is_null() {
            return;
        }
        win::refresh(self.overlay);
    }

    fn action(&mut self, action: Action) {
        if action == Action::Close {
            self.close_overlay();
            return;
        }
        let tool = VIEW.with_borrow_mut(|view| {
            let view = view.as_mut()?;
            let Phase::Annotate(annotation) = &mut view.phase else {
                return None;
            };
            if annotation.session.is_drawing() {
                return None;
            }
            if let Action::Tool(tool) = action {
                view.tool = tool;
            }
            Some(view.tool)
        });
        let Some(tool) = tool else { return };
        match action {
            Action::Undo => {
                VIEW.with_borrow_mut(|view| {
                    let view = view.as_mut().expect("open overlay");
                    if let Phase::Annotate(annotation) = &mut view.phase {
                        annotation.session.undo(&view.frozen);
                    }
                });
            }
            Action::Save => self.save(),
            Action::Ocr => self.start_ocr(),
            Action::Style(control) => self.edit_style(tool, control),
            Action::Tool(_) | Action::Close => {}
        }
        self.refresh_view();
    }

    fn start_ocr(&mut self) {
        if self.ocr_pending.is_some() {
            self.notice("OCR is still processing the previous selection.");
            return;
        }
        let result = (|| {
            let path = ocr::package(&self.directory)
                .ok_or_else(|| io::Error::other("The portable OCR package is missing files."))?;
            let image = VIEW.with_borrow(|view| match &view.as_ref()?.phase {
                Phase::Annotate(annotation) => Some(annotation.session.image().clone()),
                _ => None,
            });
            let Some(image) = image else { return Ok(()) };
            if self.ocr_worker.is_none() {
                let host = self.host as usize;
                self.ocr_worker = Some(Worker::start(ocr::NativeEngine::load, move || unsafe {
                    PostMessageW(host as HWND, OCR_COMPLETE, 0, 0);
                })?);
            }
            self.ocr_worker.as_ref().unwrap().submit(path, image)?;
            self.ocr_pending = Some(unsafe { GetClipboardSequenceNumber() });
            self.dismiss_overlay();
            Ok::<_, io::Error>(())
        })();
        if let Err(error) = result {
            self.notice(&format!("OCR failed. {error}"));
        }
    }

    fn finish_ocr(&mut self) {
        let Some(result) = self.ocr_worker.as_ref().and_then(Worker::result) else {
            return;
        };
        let Some(sequence) = self.ocr_pending.take() else {
            return;
        };
        match result {
            Ok(text) if text.trim().is_empty() => {
                self.notice("OCR found no text in the selection.")
            }
            Ok(text) => match win::publish_text(self.host, &text, sequence) {
                Ok(true) => {}
                Ok(false) => self.notice("The clipboard changed while OCR was running."),
                Err(error) => self.notice(&format!("Could not copy OCR text. {error}")),
            },
            Err(error) => self.notice(&format!("OCR failed. {error}")),
        }
    }

    fn publish(&self) {
        let result = VIEW.with_borrow(|view| match view.as_ref().map(|view| &view.phase) {
            Some(Phase::Annotate(annotation)) => {
                win::publish_clipboard(self.host, annotation.session.image())
            }
            _ => Ok(()),
        });
        if let Err(error) = result {
            self.notice(&format!("Could not update the clipboard. {error}"));
        }
    }

    fn save(&mut self) {
        let window = self.overlay;
        let result = modal(|| {
            let folder = self.settings.save.folder(&self.directory, || {
                win::known_folder(&FOLDERID_Pictures).ok()
            })?;
            let name = self.settings.save.filename(win::local_time())?;
            win::png_destination(window, folder.as_deref(), &name)
        })
        .and_then(|path| {
            let Some(path) = path else { return Ok(false) };
            VIEW.with_borrow(|view| {
                if let Some(Phase::Annotate(annotation)) = view.as_ref().map(|view| &view.phase) {
                    save_png(&path, annotation.session.image())?;
                }
                Ok(true)
            })
        });
        match result {
            Ok(true) => self.close_overlay(),
            Ok(false) => self.check_foreground(),
            Err(error) => {
                modal(|| {
                    win::message_box(
                        window,
                        NAME,
                        &format!("Could not save PNG. {error}"),
                        MB_ICONERROR,
                    )
                });
                self.check_foreground();
            }
        }
    }

    fn open_editor(&mut self) {
        let result = VIEW.with_borrow(|view| {
            let Some(Phase::Annotate(annotation)) = view.as_ref().map(|view| &view.phase) else {
                return Ok(false);
            };
            if annotation.session.is_drawing() {
                return Ok(false);
            }
            let executable = match self.settings.editor.configured_executable(&self.directory) {
                Some(executable) => executable,
                None => win::paint_program()?,
            };
            let timestamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(io::Error::other)?
                .as_nanos();
            let directory = std::env::temp_dir().join(format!(
                "SleipnirCapture-{}-{timestamp}",
                std::process::id()
            ));
            fs::create_dir(&directory)?;
            let snapshot = directory.join("SleipnirCapture.png");
            let launch = save_png(&snapshot, annotation.session.image()).and_then(|()| {
                std::process::Command::new(&executable)
                    .current_dir(executable.parent().expect("resolved editor path"))
                    .arg(&snapshot)
                    .spawn()
                    .map(|_| ())
            });
            if let Err(error) = launch {
                let _ = fs::remove_file(snapshot);
                let _ = fs::remove_dir(directory);
                return Err(io::Error::other(format!(
                    "Could not hand off to {}. {error}",
                    executable.display()
                )));
            }
            // The editor can keep this file open after its launcher process exits.
            Ok(true)
        });
        match result {
            Ok(true) => self.close_overlay(),
            Ok(false) => {}
            Err(error) => {
                modal(|| win::message_box(self.overlay, NAME, &error.to_string(), MB_ICONERROR));
                self.check_foreground();
            }
        }
    }

    fn edit_style(&mut self, tool: Tool, control: StyleControl) {
        let control = if tool == Tool::Mosaic && control == StyleControl::All {
            StyleControl::Effect
        } else {
            control
        };
        let details = VIEW.with_borrow(|view| {
            let view = view.as_ref()?;
            let Phase::Annotate(annotation) = &view.phase else {
                return None;
            };
            if annotation.session.is_drawing() {
                return None;
            }
            let row = annotation.toolbar.style_rect(control);
            Some((
                view.styles[tool.index()],
                Point {
                    x: view.screen.x + row.x,
                    y: view.screen.y + row.bottom(),
                },
            ))
        });
        let Some((mut style, at)) = details else {
            return;
        };
        modal(|| {
            if control == StyleControl::Color {
                if let Some(rgb) = win::choose_color(self.overlay, style.rgb, &mut self.palette) {
                    style.rgb = rgb;
                }
                return;
            }
            let Some(menu) = Menu::new() else { return };
            match control {
                StyleControl::All => {
                    menu.item(COLOR, "Color…", false);
                    menu.options("Width", WIDTH, &WIDTHS, style.width, " px");
                    menu.options("Opacity", OPACITY, &OPACITIES, style.opacity, "%");
                }
                StyleControl::Width => menu.values(WIDTH, &WIDTHS, style.width, " px"),
                StyleControl::EffectSize => menu.values(WIDTH, &MOSAIC_WIDTHS, style.width, " px"),
                StyleControl::Effect => {
                    for (index, effect) in image::MosaicEffect::ALL.into_iter().enumerate() {
                        menu.item(
                            EFFECT + index as u32,
                            effect.label(),
                            style.effect == effect,
                        );
                    }
                }
                StyleControl::Opacity => menu.values(OPACITY, &OPACITIES, style.opacity, "%"),
                StyleControl::Color => unreachable!(),
            }
            match menu.track(self.overlay, at) {
                COLOR => {
                    if let Some(rgb) = win::choose_color(self.overlay, style.rgb, &mut self.palette)
                    {
                        style.rgb = rgb;
                    }
                }
                i if (WIDTH + 1..=WIDTH + 32).contains(&i) => style.width = (i - WIDTH) as u8,
                i if (OPACITY + 1..=OPACITY + 100).contains(&i) => {
                    style.opacity = (i - OPACITY) as u8
                }
                i if (EFFECT..EFFECT + image::MosaicEffect::ALL.len() as u32).contains(&i) => {
                    style.effect = image::MosaicEffect::ALL[(i - EFFECT) as usize];
                }
                _ => {}
            }
        });
        VIEW.with_borrow_mut(|view| {
            if let Some(view) = view {
                view.styles[tool.index()] = style;
            }
        });
        self.check_foreground();
        self.refresh_view();
    }

    fn check_foreground(&mut self) {
        if unsafe { GetForegroundWindow() } != self.overlay {
            self.close_overlay();
        }
    }

    fn close_overlay(&mut self) {
        if self.overlay.is_null() {
            return;
        }
        self.publish();
        self.dismiss_overlay();
    }

    fn dismiss_overlay(&mut self) {
        let window = std::mem::replace(&mut self.overlay, null_mut());
        VIEW.set(None);
        unsafe { DestroyWindow(window) };
        let due = Instant::now() + Duration::from_millis(u64::from(IDLE_TRIM_MS));
        if unsafe { SetTimer(self.host, IDLE_TRIM_TIMER, IDLE_TRIM_MS, None) } != 0 {
            self.trim_due = Some(due);
        }
        if self.state_dirty {
            self.state_dirty = false;
            if let Err(error) = self.settings.saved.write(&self.directory) {
                self.notice(&format!(
                    "Could not save the last used style beside the EXE. {error}"
                ));
            }
        }
    }

    fn cancel_idle_trim(&mut self) {
        if self.trim_due.take().is_some() {
            unsafe { KillTimer(self.host, IDLE_TRIM_TIMER) };
        }
    }

    fn trim_if_idle(&mut self) {
        let Some(due) = self.trim_due.filter(|_| self.overlay.is_null()) else {
            return;
        };
        if let Some(remaining) = due.checked_duration_since(Instant::now()) {
            // A queued timer message can predate the current deadline.
            let interval = remaining.as_millis() as u32 + 1;
            unsafe { SetTimer(self.host, IDLE_TRIM_TIMER, interval, None) };
            return;
        }
        self.cancel_idle_trim();
        // SIZE_T(-1) for both limits asks Windows to trim the working set.
        unsafe { SetProcessWorkingSetSizeEx(GetCurrentProcess(), usize::MAX, usize::MAX, 0) };
    }

    fn tray_data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.host,
            uID: TRAY_ID,
            ..Default::default()
        }
    }

    fn add_tray(&self) -> io::Result<()> {
        let mut icon = self.tray_data();
        icon.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        icon.uCallbackMessage = TRAY_MESSAGE;
        let tray_icon = unsafe {
            CreateIconFromResourceEx(
                TRAY_ICON_RESOURCE.0.as_ptr(),
                TRAY_ICON_RESOURCE.0.len() as u32,
                1,
                0x0003_0000,
                GetSystemMetrics(SM_CXSMICON),
                GetSystemMetrics(SM_CYSMICON),
                0,
            )
        };
        if tray_icon.is_null() {
            return Err(io::Error::last_os_error());
        }
        icon.hIcon = tray_icon;
        copy_text(&mut icon.szTip, NAME);
        let added = unsafe { Shell_NotifyIconW(NIM_ADD, &icon) };
        unsafe { DestroyIcon(tray_icon) };
        if added == 0 {
            return Err(io::Error::other(
                "Could not add the notification-area icon.",
            ));
        }
        Ok(())
    }

    fn notice(&self, message: &str) {
        let mut icon = self.tray_data();
        icon.uFlags = NIF_INFO;
        icon.dwInfoFlags = NIIF_WARNING;
        copy_text(&mut icon.szInfoTitle, NAME);
        copy_text(&mut icon.szInfo, message);
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &icon) };
    }

    fn tray_menu(&mut self) {
        let Some(menu) = Menu::new() else { return };
        menu.item(CONFIG, "Config", false);
        menu.item(
            STARTUP,
            "Auto start when Windows start",
            win::startup_shortcut().is_ok_and(|link| link.is_file()),
        );
        menu.item(ABOUT, "About", false);
        menu.item(EXIT, "Exit", false);
        unsafe { SetForegroundWindow(self.host) };
        let command = menu.track(self.host, win::cursor());
        unsafe { PostMessageW(self.host, WM_NULL, 0, 0) };
        match command {
            STARTUP => {
                if let Err(error) = win::toggle_startup() {
                    self.notice(&format!("Could not change startup settings. {error}"));
                }
            }
            CONFIG => {
                let result = win::edit_config(&self.directory);
                if let Err(error) = result {
                    self.notice(&format!("Could not open config.toml. {error}"));
                }
            }
            ABOUT => {
                let version = env!("CARGO_PKG_VERSION");
                win::message_box(
                    self.host,
                    NAME,
                    &format!("{NAME} {version}\nCapture: {}", self.settings.hotkey_name),
                    MB_ICONINFORMATION,
                );
            }
            EXIT => enqueue(Event::Exit),
            _ => {}
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.ocr_worker.take();
        self.close_overlay();
        self.cancel_idle_trim();
        unsafe {
            KillTimer(self.host, CONFIG_RELOAD_TIMER);
            if let Some(id) = self.hotkey_id {
                UnregisterHotKey(self.host, id);
            }
            if self.config_watch != INVALID_HANDLE_VALUE {
                FindCloseChangeNotification(self.config_watch);
            }
            Shell_NotifyIconW(NIM_DELETE, &self.tray_data());
            DestroyWindow(self.host);
        }
    }
}

fn save_png(path: &Path, image: &image::Image) -> io::Result<()> {
    let temporary = path.with_file_name(format!(".SleipnirCapture-{}.tmp", std::process::id()));
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let result = image
        .write_png(file)
        .and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

fn modal<T>(operation: impl FnOnce() -> T) -> T {
    let previous = MODAL.replace(true);
    let result = operation();
    MODAL.set(previous);
    result
}

fn copy_text(target: &mut [u16], text: &str) {
    let max_len = target.len() - 1;
    for (destination, unit) in target[..max_len].iter_mut().zip(text.encode_utf16()) {
        *destination = unit;
    }
}

fn enqueue(event: Event) {
    EVENTS.with_borrow_mut(|events| events.push_back(event));
}

struct Menu(HMENU);

impl Menu {
    fn new() -> Option<Self> {
        let menu = unsafe { CreatePopupMenu() };
        (!menu.is_null()).then_some(Self(menu))
    }

    fn item(&self, id: u32, label: &str, checked: bool) {
        let flags = MF_STRING | if checked { MF_CHECKED } else { MF_UNCHECKED };
        unsafe { AppendMenuW(self.0, flags, id as usize, win::wide(label).as_ptr()) };
    }

    fn options(&self, name: &str, base: u32, choices: &[u8], current: u8, suffix: &str) {
        let Some(submenu) = Self::new() else { return };
        submenu.values(base, choices, current, suffix);
        let attached = unsafe {
            AppendMenuW(
                self.0,
                MF_STRING | MF_POPUP,
                submenu.0 as usize,
                win::wide(name).as_ptr(),
            )
        } != 0;
        if attached {
            std::mem::forget(submenu);
        }
    }

    fn values(&self, base: u32, choices: &[u8], current: u8, suffix: &str) {
        let mut choices = choices.to_vec();
        if !choices.contains(&current) {
            choices.push(current);
            choices.sort_unstable();
        }
        for value in choices {
            self.item(
                base + u32::from(value),
                &format!("{value}{suffix}"),
                value == current,
            );
        }
    }

    fn track(&self, owner: HWND, point: Point) -> u32 {
        unsafe {
            TrackPopupMenu(
                self.0,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                point.x,
                point.y,
                0,
                owner,
                null(),
            ) as u32
        }
    }
}

impl Drop for Menu {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { DestroyMenu(self.0) };
        }
    }
}

fn create_popup(class: &str, style: u32, rect: Rect) -> io::Result<HWND> {
    let window = unsafe {
        CreateWindowExW(
            style,
            win::wide(class).as_ptr(),
            win::wide(NAME).as_ptr(),
            WS_POPUP,
            rect.x,
            rect.y,
            rect.w,
            rect.h,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            win::NO_PARAM,
        )
    };
    if window.is_null() {
        Err(io::Error::last_os_error())
    } else {
        Ok(window)
    }
}

fn activate_popup(window: HWND) -> io::Result<()> {
    unsafe {
        SetWindowPos(
            window,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        ShowWindow(window, SW_SHOW);
        SetForegroundWindow(window);
        if GetForegroundWindow() != window {
            return Err(io::Error::other(
                "Windows did not activate the capture window.",
            ));
        }
        SetFocus(window);
        UpdateWindow(window);
    }
    Ok(())
}

fn editor_point(lparam: LPARAM) -> Point {
    let mut point = win::win_param(lparam);
    VIEW.with_borrow(|view| {
        if let Some(Phase::Annotate(annotation)) = view.as_ref().map(|view| &view.phase) {
            let bounds = annotation.window_bounds();
            point.x += bounds.x;
            point.y += bounds.y;
        }
    });
    point
}

fn editor_layout() -> (Point, Rect, Rect, Rect) {
    VIEW.with_borrow(|view| {
        let view = view.as_ref().expect("open editor");
        let Phase::Annotate(annotation) = &view.phase else {
            unreachable!("completed selection");
        };
        let bounds = annotation.window_bounds();
        let origin = Point {
            x: view.screen.x + bounds.x,
            y: view.screen.y + bounds.y,
        };
        (
            origin,
            bounds,
            annotation.session.frame_bounds(),
            annotation.toolbar.outer,
        )
    })
}

fn register_windows() -> io::Result<HWND> {
    unsafe {
        let instance = GetModuleHandleW(null());
        let host_name = win::wide("SleipnirCapture.Host");
        let overlay_name = win::wide(OVERLAY_CLASS);
        let host = WNDCLASSW {
            hInstance: instance,
            lpszClassName: host_name.as_ptr(),
            lpfnWndProc: Some(host_proc),
            ..Default::default()
        };
        let overlay = WNDCLASSW {
            hInstance: instance,
            lpszClassName: overlay_name.as_ptr(),
            lpfnWndProc: Some(overlay_proc),
            hCursor: LoadCursorW(null_mut(), IDC_CROSS),
            ..Default::default()
        };
        if RegisterClassW(&host) == 0 || RegisterClassW(&overlay) == 0 {
            return Err(io::Error::last_os_error());
        }
        TASKBAR_CREATED.set(RegisterWindowMessageW(win::wide("TaskbarCreated").as_ptr()));
        let window = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            host_name.as_ptr(),
            win::wide(NAME).as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            win::NO_PARAM,
        );
        if window.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(window)
        }
    }
}

unsafe extern "system" fn host_proc(
    window: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let event = match msg {
        WM_HOTKEY => Event::Hotkey(wparam as i32),
        WM_TIMER if wparam == IDLE_TRIM_TIMER => Event::IdleTrim,
        WM_TIMER if wparam == CONFIG_RELOAD_TIMER => Event::ReloadConfig,
        OCR_COMPLETE => Event::OcrComplete,
        TRAY_MESSAGE if lparam as u32 == WM_LBUTTONUP => Event::Capture,
        TRAY_MESSAGE if lparam as u32 == WM_RBUTTONUP => Event::TrayMenu,
        WM_CLOSE => Event::Exit,
        WM_DISPLAYCHANGE => Event::DisplayChanged,
        msg if msg != 0 && msg == TASKBAR_CREATED.get() => Event::RestoreTray,
        _ => return unsafe { DefWindowProcW(window, msg, wparam, lparam) },
    };
    enqueue(event);
    unsafe { PostMessageW(window, WM_NULL, 0, 0) };
    0
}

unsafe extern "system" fn overlay_proc(
    window: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        let input = match msg {
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(window, &mut paint);
                VIEW.with_borrow(|view| {
                    if let Some(view) = view {
                        view.paint(dc);
                    }
                });
                EndPaint(window, &paint);
                return 0;
            }
            WM_ERASEBKGND => return 1,
            WM_SETCURSOR => {
                let point = win::cursor();
                let cursor = VIEW.with_borrow(|view| {
                    view.as_ref().map_or(IDC_ARROW, |view| {
                        let local = Point {
                            x: point.x - view.screen.x,
                            y: point.y - view.screen.y,
                        };
                        match &view.phase {
                            Phase::Select { .. } => IDC_CROSS,
                            Phase::Annotate(a) if a.toolbar.outer.contains(local) => IDC_ARROW,
                            Phase::Annotate(a) => match a.session.frame_action(local) {
                                Some(FrameAction::Move) => IDC_SIZEALL,
                                Some(FrameAction::Resize(0, _)) => IDC_SIZENS,
                                Some(FrameAction::Resize(_, 0)) => IDC_SIZEWE,
                                Some(FrameAction::Resize(x, y)) if x == y => IDC_SIZENWSE,
                                Some(FrameAction::Resize(..)) => IDC_SIZENESW,
                                None if a.session.rect().contains(local) => IDC_CROSS,
                                None => IDC_ARROW,
                            },
                        }
                    })
                });
                SetCursor(LoadCursorW(null_mut(), cursor));
                return 1;
            }
            WM_LBUTTONDOWN if !MODAL.get() => Input::Down(editor_point(lparam)),
            WM_MOUSEMOVE if !MODAL.get() => Input::Move(editor_point(lparam)),
            WM_LBUTTONUP if !MODAL.get() => Input::Up(editor_point(lparam)),
            WM_RBUTTONUP if !MODAL.get() => Input::Context(editor_point(lparam)),
            WM_KEYDOWN if !MODAL.get() => Input::Key(wparam as u32),
            WM_SYSKEYDOWN
                if !MODAL.get() && (0x31..=0x35).contains(&wparam) && lparam & (1 << 29) != 0 =>
            {
                Input::Key(wparam as u32)
            }
            WM_SYSCHAR if !MODAL.get() && (0x31..=0x35).contains(&wparam) => return 0,
            WM_ACTIVATE if wparam as u16 == WA_INACTIVE as u16 && !MODAL.get() => {
                PostMessageW(window, WM_NULL, 0, 0);
                Input::Close
            }
            WM_CAPTURECHANGED if !MODAL.get() => Input::LostMouse,
            WM_CLOSE => Input::Close,
            _ => return DefWindowProcW(window, msg, wparam, lparam),
        };
        enqueue(Event::Overlay(window, input));
        0
    }
}
