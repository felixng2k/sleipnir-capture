mod clipboard;
mod display;
mod idle;
mod keys;
mod menu;
mod output;
mod toolbar;
mod tray;

use std::env;
use std::fs;
use std::path::PathBuf;

use sleipnir_capture::annotation::{Annotation, FrameAction};
use sleipnir_capture::image::{Image, Point, Rect, Style, Tool};
use sleipnir_capture::settings::{Settings, ensure_config};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::*;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{COPY_DEPTH_FROM_PARENT, CURRENT_TIME};

use crate::capture_ui::{ACCENT, Action, BACKGROUND, Palette, StyleControl, Toolbar};

use self::display::{Display, Surface, rectangle};
use self::keys::{ESCAPE, FALLBACK_HOTKEY, FALLBACK_NAME, Keys};
use self::menu::{Choice, MAX_MENU_HEIGHT, MAX_MENU_WIDTH, Menu, Popup};
use self::toolbar::{Canvas, ToolbarView};
use self::tray::{Tray, TrayAction};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const ORIGIN: Point = Point { x: 0, y: 0 };

pub fn run() -> Result<()> {
    let capture_now = match env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [arg] if arg == "--clipboard-owner" => return clipboard::serve(),
        [] => false,
        [arg] if arg == "--capture" => true,
        [arg] if arg == "--help" || arg == "-h" => {
            println!(
                "Usage: SleipnirCapture [--capture]\n\
                      Use --capture to start a capture. On X11, the configured global hotkey also works.\n\
                      Editor: Alt+1-5 tools, C style, E external editor, Ctrl+Z undo,\n\
                      Ctrl+S save PNG, Ctrl+C copy, Esc close, Ctrl+Q quit."
            );
            return Ok(());
        }
        _ => return Err("Usage: SleipnirCapture [--capture]".into()),
    };
    if env::var("XDG_SESSION_TYPE").as_deref() == Ok("wayland")
        || (env::var_os("WAYLAND_DISPLAY").is_some() && env::var_os("DISPLAY").is_none())
    {
        return Err("This release requires an X11 desktop session.".into());
    }
    let display = Display::open()?;
    let keys = Keys::read(&display.conn)?;
    let config_dir = config_directory()?;
    let config = ensure_config(&config_dir)?;
    let (settings, _) = Settings::load(&config_dir);
    for warning in &settings.warnings {
        eprintln!("SleipnirCapture: {warning}");
    }
    let mut tray = None;
    let mut hotkey_label = String::from("None");
    if !capture_now {
        match Tray::new(&display) {
            Ok(icon) => tray = Some(icon),
            Err(error) => eprintln!("SleipnirCapture: Tray unavailable: {error}"),
        }
        let preferred = &settings.hotkey_name;
        let active = if keys.try_grab(&display.conn, display.root, settings.hotkey)? {
            Some(preferred.as_str())
        } else if settings.hotkey != FALLBACK_HOTKEY
            && keys.try_grab(&display.conn, display.root, FALLBACK_HOTKEY)?
        {
            eprintln!("SleipnirCapture: {preferred} is already in use. Using {FALLBACK_NAME}.");
            Some(FALLBACK_NAME)
        } else {
            let busy = if settings.hotkey == FALLBACK_HOTKEY {
                preferred.clone()
            } else {
                format!("{preferred} and {FALLBACK_NAME}")
            };
            let error = format!(
                "Shortcut unavailable ({busy}). Change hotkey in {} or run with --capture.",
                config.display()
            );
            if !tray.as_ref().is_some_and(Tray::available) {
                return Err(error.into());
            }
            eprintln!("SleipnirCapture: {error} Click the tray icon to capture.");
            None
        };
        if let Some(active) = active {
            hotkey_label = active.to_owned();
            println!("SleipnirCapture X11 ready. Press {active} to capture.");
        }
    }
    let autostart = config_dir
        .parent()
        .expect("XDG config root")
        .join("autostart/sleipnir-capture.desktop");
    let mut app = App {
        display,
        keys,
        settings,
        config_dir,
        session: None,
        tray,
        hotkey_label,
        autostart,
    };
    if capture_now {
        app.start_capture()?;
    }
    app.event_loop(capture_now)
}

fn config_directory() -> Result<PathBuf> {
    let directory = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .ok_or("Could not locate an XDG config directory.")?
        .join("sleipnir-capture");
    fs::create_dir_all(&directory)?;
    Ok(directory)
}

struct App {
    display: Display,
    keys: Keys,
    settings: Settings,
    config_dir: PathBuf,
    session: Option<Session>,
    tray: Option<Tray>,
    hotkey_label: String,
    autostart: PathBuf,
}

struct Session {
    window: Window,
    previous_focus: Window,
    frozen: Image,
    buffer: Surface,
    bounds: Rect,
    phase: Phase,
    pointer: Point,
    tool: Tool,
    cursor: Cursor,
    hovered: Option<Action>,
    pressed: Option<Action>,
    popup: Option<Popup>,
    status: Option<&'static str>,
}

enum Phase {
    Select {
        anchor: Option<Point>,
        bright: Surface,
        dim: Surface,
    },
    Edit(Annotation),
}

impl App {
    fn event_loop(&mut self, capture_now: bool) -> Result<()> {
        self.display.conn.flush()?;
        let mut trim_due = None;
        loop {
            let Some(event) = idle::next_event(&self.display.conn, trim_due)? else {
                trim_due = None;
                idle::trim();
                continue;
            };
            if let Event::Error(error) = &event {
                eprintln!("SleipnirCapture: X11 request failed: {error:?}");
                continue;
            }
            let palette = self.palette();
            if let Some(tray) = self.tray.as_mut() {
                match tray.event(
                    &self.display,
                    &self.keys,
                    &event,
                    &palette,
                    &self.autostart,
                    &self.hotkey_label,
                ) {
                    Ok(Some(TrayAction::Exit)) => return Ok(()),
                    Ok(Some(action)) => {
                        if let Err(error) = self.tray_action(action) {
                            eprintln!("SleipnirCapture: {error}");
                        }
                        if self.session.is_some() {
                            trim_due = None;
                        }
                        self.display.conn.flush()?;
                        continue;
                    }
                    Ok(None) => self.display.conn.flush()?,
                    Err(error) => eprintln!("SleipnirCapture: Tray: {error}"),
                }
            }
            if let Event::KeyPress(key) = event {
                if key.event == self.display.root && self.session.is_none() {
                    if let Err(error) = self.start_capture() {
                        eprintln!("SleipnirCapture: {error}");
                    } else {
                        trim_due = None;
                    }
                    continue;
                }
            }
            let Some(mut session) = self.session.take() else {
                continue;
            };
            match self.handle_event(&mut session, event) {
                Ok(Next::Keep) => self.session = Some(session),
                Ok(Next::Close) => self.close(session)?,
                Ok(Next::Quit) => {
                    self.close(session)?;
                    return Ok(());
                }
                Err(error) => {
                    eprintln!("SleipnirCapture: {error}");
                    self.close(session)?;
                }
            }
            self.display.conn.flush()?;
            if capture_now && self.session.is_none() {
                return Ok(());
            }
            if self.session.is_none() {
                trim_due = Some(idle::deadline());
            }
        }
    }

    fn tray_action(&mut self, action: TrayAction) -> Result<()> {
        match action {
            TrayAction::Capture => {
                if let Some(session) = self.session.take() {
                    self.close(session)?;
                }
                self.start_capture()
            }
            TrayAction::Config => output::open_config(&self.config_dir.join("config.toml")),
            TrayAction::ToggleAutostart => output::toggle_autostart(&self.autostart),
            TrayAction::Exit => unreachable!(),
        }
    }

    fn start_capture(&mut self) -> Result<()> {
        let frozen = self.display.capture()?;
        let bounds = frozen.bounds();
        let bright = self.display.pixmap(bounds.w, bounds.h)?;
        self.display.put(bright.id, &frozen, ORIGIN)?;
        let dim = self.display.pixmap(bounds.w, bounds.h)?;
        self.display.put(
            dim.id,
            &frozen.dimmed(self.settings.appearance.dim_percent),
            ORIGIN,
        )?;
        let buffer = self.display.pixmap(bounds.w, bounds.h)?;
        let conn = &self.display.conn;
        let previous_focus = conn.get_input_focus()?.reply()?.focus;
        let pointer = conn.query_pointer(self.display.root)?.reply()?;
        let window = conn.generate_id()?;
        conn.create_window(
            COPY_DEPTH_FROM_PARENT,
            window,
            self.display.root,
            0,
            0,
            bounds.w as u16,
            bounds.h as u16,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new()
                .override_redirect(1)
                .cursor(self.display.cursors.crosshair)
                .event_mask(
                    EventMask::EXPOSURE
                        | EventMask::KEY_PRESS
                        | EventMask::BUTTON_PRESS
                        | EventMask::BUTTON_RELEASE
                        | EventMask::POINTER_MOTION
                        | EventMask::ENTER_WINDOW
                        | EventMask::LEAVE_WINDOW
                        | EventMask::FOCUS_CHANGE,
                ),
        )?
        .check()?;
        let session = Session {
            window,
            previous_focus,
            frozen,
            buffer,
            bounds,
            phase: Phase::Select {
                anchor: None,
                bright,
                dim,
            },
            pointer: Point {
                x: pointer.root_x.into(),
                y: pointer.root_y.into(),
            },
            tool: self.settings.saved.tool.unwrap_or(Tool::Pen),
            cursor: self.display.cursors.crosshair,
            hovered: None,
            pressed: None,
            popup: None,
            status: None,
        };
        // Install a complete first frame before making the overlay visible.
        let shown = (|| -> Result<()> {
            conn.change_property8(
                PropMode::REPLACE,
                window,
                AtomEnum::WM_NAME,
                AtomEnum::STRING,
                b"SleipnirCapture",
            )?
            .check()?;
            self.paint_to_buffer(&session)?;
            conn.change_window_attributes(
                window,
                &ChangeWindowAttributesAux::new().background_pixmap(session.buffer.id),
            )?;
            conn.map_window(window)?.check()?;
            conn.set_input_focus(InputFocus::PARENT, window, CURRENT_TIME)?
                .check()?;
            conn.flush()?;
            Ok(())
        })();
        if let Err(error) = shown {
            let _ = conn.destroy_window(window);
            let _ = conn.flush();
            return Err(error);
        }
        self.session = Some(session);
        Ok(())
    }

    fn close(&self, mut session: Session) -> Result<()> {
        if let Some(popup) = session.popup.take() {
            popup.close(&self.display)?;
        }
        let conn = &self.display.conn;
        if conn.get_input_focus()?.reply()?.focus == session.window {
            // A previous window may have been closed during capture.
            let _ = conn
                .set_input_focus(InputFocus::PARENT, session.previous_focus, CURRENT_TIME)?
                .check();
        }
        conn.destroy_window(session.window)?;
        Ok(())
    }

    fn handle_event(&mut self, session: &mut Session, event: Event) -> Result<Next> {
        if let Event::FocusOut(focus) = &event {
            if focus.event == session.window
                && focus.mode == NotifyMode::NORMAL
                && self.display.conn.get_input_focus()?.reply()?.focus != session.window
            {
                return Ok(Next::Close);
            }
        }
        if let Event::Expose(expose) = &event {
            if expose.window == session.window && expose.count == 0 {
                self.paint(session)?;
            }
            return Ok(Next::Keep);
        }
        if session.popup.is_some() {
            return self.menu_event(session, event);
        }
        match event {
            Event::KeyPress(event) if event.event == session.window => {
                let key = self.keys.symbol(event.detail);
                let control = has_control(event.state);
                let action = match key {
                    ESCAPE => Some(Action::Close),
                    0x71 if control => return Ok(Next::Quit),
                    0x73 if control => Some(Action::Save),
                    0x7a if control => Some(Action::Undo),
                    0x63 if control => {
                        if let Phase::Edit(annotation) = &session.phase {
                            self.publish(annotation.image());
                        }
                        None
                    }
                    0x63 => Some(Action::Style(StyleControl::All)),
                    0x65 if !control => return self.open_editor(session),
                    0x31..=0x35 if !control => Some(Action::Tool(Tool::ALL[(key - 0x31) as usize])),
                    _ => None,
                };
                if let Some(action) = action {
                    return self.dispatch(session, action);
                }
            }
            Event::ButtonPress(event) if event.event == session.window && event.detail == 1 => {
                let point = root_point(event.root_x, event.root_y);
                session.pointer = point;
                match &mut session.phase {
                    Phase::Select { anchor, .. } => {
                        *anchor = Some(point);
                        self.paint(session)?;
                    }
                    Phase::Edit(annotation) => {
                        let bar = toolbar(annotation.rect(), session.frozen.bounds());
                        if bar.outer.contains(point) {
                            session.pressed = bar.action(point, session.tool);
                            self.refresh_hover(session, point)?;
                            self.paint_toolbar(session)?;
                        } else if !annotation.start_reframe(point)
                            && annotation.rect().contains(point)
                        {
                            annotation.start_stroke(
                                point,
                                session.tool,
                                self.settings.styles[session.tool.index()],
                            );
                            self.paint_crop(session)?;
                        }
                    }
                }
            }
            Event::MotionNotify(event) if event.event == session.window => {
                let point = root_point(event.root_x, event.root_y);
                if session.pointer == point {
                    return Ok(Next::Keep);
                }
                session.pointer = point;
                match &mut session.phase {
                    Phase::Select { .. } => self.paint(session)?,
                    Phase::Edit(annotation) => {
                        if annotation.preview_reframe(point, &session.frozen) {
                            self.update_layout(session)?;
                            self.paint(session)?;
                        } else if annotation.has_live_stroke() {
                            annotation.update_stroke(point);
                            self.paint_crop(session)?;
                        } else if self.refresh_hover(session, point)? {
                            self.paint_toolbar(session)?;
                        }
                    }
                }
            }
            Event::LeaveNotify(event)
                if event.event == session.window && event.mode == NotifyMode::NORMAL =>
            {
                if session.hovered.take().is_some() {
                    self.paint_toolbar(session)?;
                }
            }
            Event::EnterNotify(event)
                if event.event == session.window && event.mode == NotifyMode::NORMAL =>
            {
                let point = root_point(event.root_x, event.root_y);
                session.pointer = point;
                if self.refresh_hover(session, point)? {
                    self.paint_toolbar(session)?;
                }
            }
            Event::ButtonRelease(event) if event.event == session.window && event.detail == 1 => {
                let point = root_point(event.root_x, event.root_y);
                session.pointer = point;
                match &mut session.phase {
                    Phase::Select { anchor, .. } => {
                        if let Some(annotation) = anchor.take().and_then(|start| {
                            Annotation::from_selection(
                                &session.frozen,
                                start,
                                point,
                                self.settings.appearance.outline_px,
                            )
                        }) {
                            self.publish(annotation.image());
                            session.phase = Phase::Edit(annotation);
                            self.update_layout(session)?;
                            self.refresh_hover(session, point)?;
                        }
                        self.paint(session)?;
                    }
                    Phase::Edit(annotation) => {
                        let (reframed, moved) = annotation.finish_reframe(point, &session.frozen);
                        let stroke = annotation.commit(point);
                        if reframed || stroke.is_some() {
                            self.publish(annotation.image());
                        }
                        if let Some((tool, style)) = stroke {
                            self.save_style(tool, style);
                        }
                        let action = session.pressed.take();
                        if moved {
                            self.update_layout(session)?;
                        }
                        let hover_changed = self.refresh_hover(session, point)?;
                        if let Some(action) =
                            action.filter(|&action| session.hovered == Some(action))
                        {
                            return self.dispatch(session, action);
                        }
                        if moved {
                            self.paint(session)?;
                        } else {
                            if reframed || stroke.is_some() {
                                self.paint_crop(session)?;
                            }
                            if hover_changed || action.is_some() {
                                self.paint_toolbar(session)?;
                            }
                        }
                    }
                }
            }
            Event::ButtonRelease(event) if event.event == session.window && event.detail == 3 => {
                let point = root_point(event.root_x, event.root_y);
                if let Phase::Edit(annotation) = &session.phase {
                    let bar = toolbar(annotation.rect(), session.frozen.bounds());
                    let tool = match bar.action(point, session.tool) {
                        Some(Action::Tool(tool)) => Some(tool),
                        Some(Action::Style(_)) => Some(session.tool),
                        _ => None,
                    };
                    if let Some(tool) = tool {
                        self.open_menu(session, tool, StyleControl::All)?;
                    }
                }
            }
            _ => {}
        }
        Ok(Next::Keep)
    }

    fn dispatch(&mut self, session: &mut Session, action: Action) -> Result<Next> {
        if action == Action::Close {
            return Ok(Next::Close);
        }
        let Phase::Edit(annotation) = &mut session.phase else {
            return Ok(Next::Keep);
        };
        if annotation.is_drawing() {
            return Ok(Next::Keep);
        }
        session.status = None;
        match action {
            Action::Tool(tool) => session.tool = tool,
            Action::Undo => {
                if annotation.undo(&session.frozen) {
                    self.publish(annotation.image());
                    self.paint_crop(session)?;
                }
            }
            Action::Save => {
                let conn = &self.display.conn;
                conn.unmap_window(session.window)?.check()?;
                let saved = output::save(annotation.image(), &self.settings.save, &self.config_dir);
                match saved {
                    Ok(Some(path)) => {
                        println!("Saved {}", path.display());
                        return Ok(Next::Close);
                    }
                    Ok(None) => {}
                    Err(error) => {
                        eprintln!("SleipnirCapture: Could not save screenshot: {error}");
                        session.status = Some("Save failed. See terminal.");
                    }
                }
                conn.map_window(session.window)?.check()?;
                conn.set_input_focus(InputFocus::PARENT, session.window, CURRENT_TIME)?
                    .check()?;
                self.paint(session)?;
            }
            Action::Style(control) => self.open_menu(session, session.tool, control)?,
            Action::Ocr | Action::Close => unreachable!(),
        }
        self.refresh_hover(session, session.pointer)?;
        self.paint_toolbar(session)?;
        Ok(Next::Keep)
    }

    fn save_style(&mut self, tool: Tool, style: Style) {
        self.settings.styles[tool.index()] = style;
        self.settings.saved.record(tool, style);
        if let Err(error) = self.settings.saved.write(&self.config_dir) {
            eprintln!("SleipnirCapture: Could not save tool state: {error}");
        }
    }

    fn open_editor(&self, session: &mut Session) -> Result<Next> {
        let Phase::Edit(annotation) = &session.phase else {
            return Ok(Next::Keep);
        };
        if annotation.is_drawing() {
            return Ok(Next::Keep);
        }
        match output::open_editor(annotation.image(), &self.settings, &self.config_dir) {
            Ok(()) => Ok(Next::Close),
            Err(error) => {
                eprintln!("SleipnirCapture: {error}");
                session.status = Some("Editor unavailable. See terminal.");
                self.paint_toolbar(session)?;
                Ok(Next::Keep)
            }
        }
    }

    fn open_menu(&self, session: &mut Session, tool: Tool, control: StyleControl) -> Result<()> {
        let Phase::Edit(annotation) = &session.phase else {
            return Ok(());
        };
        if annotation.is_drawing() {
            return Ok(());
        }
        let screen = session.frozen.bounds();
        let bar = toolbar(annotation.rect(), screen);
        let control = if tool == Tool::Mosaic && control == StyleControl::All {
            StyleControl::Effect
        } else {
            control
        };
        let anchor = bar.style_rect(control);
        let menu = Menu::new(tool, control, self.settings.styles[tool.index()]);
        match Popup::open(&self.display, session.window, menu, anchor, screen) {
            Ok(popup) => {
                session.popup = Some(popup);
                self.update_layout(session)?;
                self.paint(session)?;
            }
            Err(error) => {
                eprintln!("SleipnirCapture: {error}");
                session.status = Some("Could not open style menu.");
            }
        }
        Ok(())
    }

    fn menu_event(&mut self, session: &mut Session, event: Event) -> Result<Next> {
        let popup = session.popup.as_mut().expect("open style menu");
        let choice = match event {
            Event::MotionNotify(event) => {
                if popup.hover(root_point(event.root_x, event.root_y)) {
                    self.paint_menu(session)?;
                }
                return Ok(Next::Keep);
            }
            Event::ButtonRelease(event) if event.detail == 1 => {
                popup.click(root_point(event.root_x, event.root_y))
            }
            Event::ButtonPress(event) if event.detail == 3 => Choice::Close,
            Event::KeyPress(event) if event.event == session.window => {
                let symbol = self.keys.symbol(event.detail);
                let control = has_control(event.state);
                if control && symbol == 0x71 {
                    return Ok(Next::Quit);
                }
                popup.menu.key(symbol, control)
            }
            _ => return Ok(Next::Keep),
        };
        if matches!(choice, Choice::Stay) {
            self.paint_menu(session)?;
            return Ok(Next::Keep);
        }
        let popup = session.popup.take().expect("open style menu");
        let tool = popup.menu.tool;
        popup.close(&self.display)?;
        self.update_layout(session)?;
        match choice {
            Choice::Set(style) => self.save_style(tool, style),
            Choice::Open(control) => self.open_menu(session, tool, control)?,
            Choice::Close | Choice::Stay => {}
        }
        let pointer = self
            .display
            .conn
            .query_pointer(self.display.root)?
            .reply()?;
        session.pointer = root_point(pointer.root_x, pointer.root_y);
        self.refresh_hover(session, session.pointer)?;
        self.paint(session)?;
        Ok(Next::Keep)
    }

    fn refresh_hover(&self, session: &mut Session, point: Point) -> Result<bool> {
        let Phase::Edit(annotation) = &session.phase else {
            return Ok(false);
        };
        let bar = toolbar(annotation.rect(), session.frozen.bounds());
        let over_toolbar = bar.outer.contains(point);
        let hovered = bar.action(point, session.tool);
        let cursors = &self.display.cursors;
        let cursor = if over_toolbar {
            cursors.arrow
        } else {
            match annotation.frame_action(point) {
                Some(FrameAction::Move) => cursors.move_area,
                Some(FrameAction::Resize(0, _)) => cursors.vertical,
                Some(FrameAction::Resize(_, 0)) => cursors.horizontal,
                Some(FrameAction::Resize(x, y)) if x == y => cursors.diagonal_down,
                Some(FrameAction::Resize(..)) => cursors.diagonal_up,
                None => cursors.crosshair,
            }
        };
        if session.cursor != cursor {
            self.display.conn.change_window_attributes(
                session.window,
                &ChangeWindowAttributesAux::new().cursor(cursor),
            )?;
            session.cursor = cursor;
        }
        Ok(std::mem::replace(&mut session.hovered, hovered) != hovered)
    }

    fn palette(&self) -> Palette {
        Palette::new(self.settings.appearance.theme)
    }

    fn publish(&self, image: &Image) {
        if let Err(error) = clipboard::publish(image) {
            eprintln!("SleipnirCapture: {error}");
        }
    }

    fn update_layout(&self, session: &mut Session) -> Result<()> {
        let Phase::Edit(annotation) = &session.phase else {
            return Ok(());
        };
        let screen = session.frozen.bounds();
        let frame = clipped(annotation.frame_bounds(), screen);
        let bar = toolbar(annotation.rect(), screen).outer;
        // Keep the same window and pixmap when a menu opens or closes. Shrinking
        // a shaped window can clip the compositor's damage to its new bounds.
        let bounds = Rect::between(
            Point {
                x: frame.x.min(bar.x),
                y: frame.y.min(bar.y - MAX_MENU_HEIGHT).max(screen.y),
            },
            Point {
                x: frame
                    .right()
                    .max(bar.right() + MAX_MENU_WIDTH)
                    .min(screen.right())
                    - 1,
                y: frame
                    .bottom()
                    .max(bar.bottom() + MAX_MENU_HEIGHT)
                    .min(screen.bottom())
                    - 1,
            },
        );
        let areas: Vec<_> = [frame, bar]
            .into_iter()
            .chain(session.popup.iter().map(|popup| popup.bounds))
            .collect();
        let resized = session.bounds != bounds;
        if session.buffer.width != bounds.w || session.buffer.height != bounds.h {
            session.buffer = self.display.pixmap(bounds.w, bounds.h)?;
        }
        session.bounds = bounds;
        let conn = &self.display.conn;
        if resized {
            // Make the new backing pixmap ready before exposing a resized window.
            self.paint_to_buffer(session)?;
            conn.change_window_attributes(
                session.window,
                &ChangeWindowAttributesAux::new().background_pixmap(session.buffer.id),
            )?;
            conn.configure_window(
                session.window,
                &ConfigureWindowAux::new()
                    .x(bounds.x)
                    .y(bounds.y)
                    .width(bounds.w as u32)
                    .height(bounds.h as u32),
            )?;
        }
        conn.shape_rectangles(
            shape::SO::SET,
            shape::SK::BOUNDING,
            ClipOrdering::UNSORTED,
            session.window,
            0,
            0,
            &areas
                .iter()
                .map(|&area| rectangle(relative(area, bounds)))
                .collect::<Vec<_>>(),
        )?;
        Ok(())
    }

    fn paint(&self, session: &Session) -> Result<()> {
        self.paint_to_buffer(session)?;
        self.display.copy(
            session.buffer.id,
            session.window,
            Rect {
                x: 0,
                y: 0,
                w: session.bounds.w,
                h: session.bounds.h,
            },
            ORIGIN,
        )
    }

    // Commit only the crop during pen motion. The toolbar may overlap it on a
    // small screen, so exclude that region from the copy to the visible window.
    fn paint_crop(&self, session: &Session) -> Result<()> {
        let Phase::Edit(annotation) = &session.phase else {
            return Ok(());
        };
        let crop = relative(annotation.rect(), session.bounds);
        self.put_crop(session, annotation, crop)?;
        self.paint_handles(session, annotation)?;
        let bar = relative(
            toolbar(annotation.rect(), session.frozen.bounds()).outer,
            session.bounds,
        );
        let x = crop.x.max(bar.x);
        let y = crop.y.max(bar.y);
        let right = crop.right().min(bar.right());
        let bottom = crop.bottom().min(bar.bottom());
        if x >= right || y >= bottom {
            return self.blit(session, crop);
        }
        for part in [
            Rect {
                h: y - crop.y,
                ..crop
            },
            Rect {
                y: bottom,
                h: crop.bottom() - bottom,
                ..crop
            },
            Rect {
                y,
                w: x - crop.x,
                h: bottom - y,
                ..crop
            },
            Rect {
                x: right,
                y,
                w: crop.right() - right,
                h: bottom - y,
            },
        ] {
            if part.w > 0 && part.h > 0 {
                self.blit(session, part)?;
            }
        }
        Ok(())
    }

    fn put_crop(&self, session: &Session, annotation: &Annotation, crop: Rect) -> Result<()> {
        let preview = annotation.preview();
        self.display.put(
            session.buffer.id,
            preview.as_ref().unwrap_or_else(|| annotation.image()),
            Point {
                x: crop.x,
                y: crop.y,
            },
        )
    }

    fn paint_handles(&self, session: &Session, annotation: &Annotation) -> Result<()> {
        for handle in annotation.handle_bars() {
            let handle = relative(handle, session.bounds);
            self.display.fill(session.buffer.id, handle, ACCENT)?;
            self.display
                .solid_outline(session.buffer.id, handle, BACKGROUND)?;
        }
        Ok(())
    }

    fn blit(&self, session: &Session, area: Rect) -> Result<()> {
        self.display.copy(
            session.buffer.id,
            session.window,
            area,
            Point {
                x: area.x,
                y: area.y,
            },
        )
    }

    fn paint_toolbar(&self, session: &Session) -> Result<()> {
        if let Phase::Edit(annotation) = &session.phase {
            let bar = toolbar(annotation.rect(), session.frozen.bounds());
            self.paint_toolbar_buffer(session, &bar)?;
            self.blit(session, relative(bar.outer, session.bounds))?;
        }
        Ok(())
    }

    fn paint_toolbar_buffer(&self, session: &Session, bar: &Toolbar) -> Result<()> {
        ToolbarView {
            tool: session.tool,
            style: self.settings.styles[session.tool.index()],
            hovered: session.hovered,
            pressed: session.pressed,
            status: session.status,
        }
        .paint(
            &Canvas {
                display: &self.display,
                surface: session.buffer.id,
            },
            bar,
            session.bounds,
            &self.palette(),
        )
    }

    fn paint_menu(&self, session: &Session) -> Result<()> {
        if let Some(popup) = &session.popup {
            let area = relative(popup.bounds, session.bounds);
            popup.paint(
                &self.display,
                &self.palette(),
                session.buffer.id,
                Point {
                    x: area.x,
                    y: area.y,
                },
            )?;
            self.blit(session, area)?;
        }
        Ok(())
    }

    fn paint_to_buffer(&self, session: &Session) -> Result<()> {
        let surface = session.buffer.id;
        let display = &self.display;
        let outline = self.settings.appearance.outline_px;
        match &session.phase {
            Phase::Select {
                anchor,
                bright,
                dim,
            } => {
                let screen = session.frozen.bounds();
                let point = screen.clamp(session.pointer);
                display.copy(dim.id, surface, screen, ORIGIN)?;
                let selection = anchor.map(|start| Rect::between(screen.clamp(start), point));
                if let Some(selected) = selection {
                    display.copy(
                        bright.id,
                        surface,
                        selected,
                        Point {
                            x: selected.x,
                            y: selected.y,
                        },
                    )?;
                    display.dashed_border(
                        surface,
                        selected.expanded(outline),
                        outline,
                        BACKGROUND,
                        ACCENT,
                    )?;
                }
                self.magnifier(surface, &session.frozen, point, selection)?;
            }
            Phase::Edit(annotation) => {
                let bounds = session.bounds;
                let frame = relative(annotation.frame_bounds(), bounds);
                display.fill(surface, frame, BACKGROUND)?;
                self.put_crop(session, annotation, relative(annotation.rect(), bounds))?;
                display.dashed_border(surface, frame, outline, BACKGROUND, ACCENT)?;
                self.paint_handles(session, annotation)?;
                self.paint_toolbar_buffer(
                    session,
                    &toolbar(annotation.rect(), session.frozen.bounds()),
                )?;
                if let Some(popup) = &session.popup {
                    let area = relative(popup.bounds, bounds);
                    popup.paint(
                        display,
                        &self.palette(),
                        surface,
                        Point {
                            x: area.x,
                            y: area.y,
                        },
                    )?;
                }
            }
        }
        Ok(())
    }

    fn magnifier(
        &self,
        surface: Drawable,
        image: &Image,
        point: Point,
        selection: Option<Rect>,
    ) -> Result<()> {
        const COLS: i32 = 17;
        const ROWS: i32 = 11;
        const CELL: i32 = 9;
        const PAD: i32 = 8;
        const MARGIN: i32 = 18;
        const WIDTH: i32 = 232;
        const FOOTER: i32 = 24;
        const HEIGHT: i32 = ROWS * CELL + 2 * PAD + 2 * FOOTER;
        let screen = image.bounds();
        if screen.w < WIDTH + 2 * MARGIN || screen.h < HEIGHT + 2 * MARGIN {
            return Ok(());
        }
        let right = screen.right() - MARGIN - WIDTH;
        let bottom = screen.bottom() - MARGIN - HEIGHT;
        let panel = [
            (MARGIN, MARGIN),
            (right, MARGIN),
            (MARGIN, bottom),
            (right, bottom),
        ]
        .into_iter()
        .map(|(x, y)| Rect {
            x,
            y,
            w: WIDTH,
            h: HEIGHT,
        })
        .max_by_key(|rect| {
            let dx = i64::from(rect.x + rect.w / 2 - point.x);
            let dy = i64::from(rect.y + rect.h / 2 - point.y);
            (
                !rect.contains(point),
                -selection.map_or(0, |crop| crop.overlap(*rect)),
                dx * dx + dy * dy,
            )
        })
        .expect("four magnifier positions");
        let canvas = Canvas {
            display: &self.display,
            surface,
        };
        canvas.fill(panel, BACKGROUND)?;
        canvas.frame(panel, 0x414E60)?;
        let zoom = Rect {
            x: panel.x + (WIDTH - COLS * CELL) / 2,
            y: panel.y + PAD,
            w: COLS * CELL,
            h: ROWS * CELL,
        };
        let pixels = (0..zoom.h)
            .flat_map(|y| {
                (0..zoom.w).map(move |x| {
                    image.pixel(screen.clamp(Point {
                        x: point.x + x / CELL - COLS / 2,
                        y: point.y + y / CELL - ROWS / 2,
                    }))
                })
            })
            .collect();
        self.display.put(
            surface,
            &Image {
                width: zoom.w,
                height: zoom.h,
                pixels,
            },
            Point {
                x: zoom.x,
                y: zoom.y,
            },
        )?;
        let target = Rect {
            x: zoom.x + COLS / 2 * CELL,
            y: zoom.y + ROWS / 2 * CELL,
            w: CELL,
            h: CELL,
        };
        canvas.frame(target.expanded(1), 0x101419)?;
        canvas.frame(target, 0xFFFFFF)?;
        let [blue, green, red, _] = image.pixel(point).to_le_bytes();
        let caption = Rect {
            x: panel.x + PAD,
            y: zoom.bottom() + PAD / 2,
            w: WIDTH - 2 * PAD,
            h: FOOTER,
        };
        canvas.label(
            caption,
            &format!("X {}     Y {}", point.x, point.y),
            false,
            0xEDF4FF,
            BACKGROUND,
        )?;
        let swatch = Rect {
            x: caption.x,
            y: caption.bottom() + 5,
            w: 13,
            h: 13,
        };
        canvas.fill(swatch, image.pixel(point))?;
        canvas.frame(swatch, 0x414E60)?;
        canvas.label(
            Rect {
                x: caption.x + 21,
                y: caption.bottom(),
                w: caption.w - 21,
                ..caption
            },
            &format!("RGB {red}, {green}, {blue}"),
            false,
            0xAABBD0,
            BACKGROUND,
        )
    }
}

enum Next {
    Keep,
    Close,
    Quit,
}

fn has_control(state: KeyButMask) -> bool {
    u16::from(state) & u16::from(KeyButMask::CONTROL) != 0
}

fn root_point(x: i16, y: i16) -> Point {
    Point {
        x: x.into(),
        y: y.into(),
    }
}

fn relative(rect: Rect, bounds: Rect) -> Rect {
    Rect {
        x: rect.x - bounds.x,
        y: rect.y - bounds.y,
        ..rect
    }
}

fn clipped(rect: Rect, screen: Rect) -> Rect {
    let x = rect.x.max(0);
    let y = rect.y.max(0);
    Rect {
        x,
        y,
        w: rect.right().min(screen.w) - x,
        h: rect.bottom().min(screen.h) - y,
    }
}

fn toolbar(crop: Rect, screen: Rect) -> Toolbar {
    Toolbar::new(crop, screen, 96, false)
}
