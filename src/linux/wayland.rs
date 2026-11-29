use std::cell::{Cell, RefCell};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use ashpd::desktop::{
    ResponseError,
    global_shortcuts::{GlobalShortcuts, NewShortcut},
    screenshot::Screenshot,
};
use futures_util::future::{AbortHandle, AbortRegistration, Abortable};
use futures_util::{StreamExt, pin_mut};
use gtk::prelude::*;
use gtk::{cairo, gdk, gdk_pixbuf, gio, glib};
use gtk4 as gtk;

use sleipnir_capture::annotation::Annotation;
use sleipnir_capture::image::{Image, Point, Rect, Tool};
use sleipnir_capture::settings::{Settings, ensure_config};

use super::{Result, config_directory, output};

const TOOLS: [&str; 5] = ["Ellipse", "Rectangle", "Arrow", "Pen", "Mosaic"];
const CAPTURE_SHORTCUT: &str = "capture";

pub fn run(capture_now: bool) -> Result<()> {
    let config = config_directory()?;
    ensure_config(&config)?;
    gdk::set_allowed_backends("wayland");
    let app = gtk::Application::builder()
        .application_id("io.github.sleipnircapture.SleipnirCapture")
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    let current = RefCell::new(None::<Rc<Editor>>);
    app.connect_command_line(move |app, command| {
        let capture = command
            .arguments()
            .get(1)
            .is_some_and(|arg| arg == OsStr::new("capture"));
        let mut current = current.borrow_mut();
        let editor = current.get_or_insert_with(|| Editor::new(app, config.clone()));
        if capture {
            editor.capture();
        } else if !editor.busy.get() {
            editor.window.present();
        }
        0
    });
    let args: &[&str] = if capture_now {
        &["SleipnirCapture", "capture"]
    } else {
        &["SleipnirCapture"]
    };
    if app.run_with_args(args) != glib::ExitCode::SUCCESS {
        return Err("Could not run the Wayland editor.".into());
    }
    Ok(())
}

struct Editor {
    window: gtk::ApplicationWindow,
    header: gtk::HeaderBar,
    scroller: gtk::ScrolledWindow,
    canvas: gtk::DrawingArea,
    status: gtk::Label,
    capture_button: gtk::Button,
    shortcut_button: gtk::Button,
    shortcut_stop: RefCell<Option<AbortHandle>>,
    save_button: gtk::Button,
    copy_button: gtk::Button,
    undo_button: gtk::Button,
    tools: Vec<gtk::ToggleButton>,
    color: gtk::ColorButton,
    width: gtk::SpinButton,
    opacity: gtk::SpinButton,
    scene: RefCell<Option<Scene>>,
    previous_scene: RefCell<Option<Scene>>,
    config: PathBuf,
    settings: RefCell<Settings>,
    tool: Cell<Tool>,
    busy: Cell<bool>,
    selecting: Cell<bool>,
    syncing_style: Cell<bool>,
    drag_origin: Cell<Option<(f64, f64)>>,
}

struct Scene {
    image: Image,
    background: cairo::ImageSurface,
    annotation: Option<Annotation>,
    anchor: Option<Point>,
    pointer: Point,
    dragging: bool,
}

impl Editor {
    fn new(app: &gtk::Application, config: PathBuf) -> Rc<Self> {
        let (settings, _) = Settings::load(&config);
        let tool = settings.saved.tool.unwrap_or(Tool::Pen);
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("SleipnirCapture")
            .default_width(1040)
            .default_height(700)
            .build();
        let header = gtk::HeaderBar::new();
        header.set_show_title_buttons(false);
        let capture_button = gtk::Button::with_label("Capture");
        let shortcut_button = gtk::Button::with_label("Global Shortcut…");
        let save_button = gtk::Button::with_label("Save As");
        let copy_button = gtk::Button::with_label("Copy");
        let undo_button = gtk::Button::with_label("Undo");
        save_button.add_css_class("suggested-action");
        header.pack_start(&capture_button);
        header.pack_start(&shortcut_button);
        header.pack_end(&save_button);
        header.pack_end(&copy_button);
        header.pack_end(&undo_button);

        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let tools: Vec<_> = TOOLS
            .into_iter()
            .map(gtk::ToggleButton::with_label)
            .collect();
        for (index, button) in tools.iter().enumerate() {
            if index != 0 {
                button.set_group(Some(&tools[0]));
            }
            button.set_tooltip_text(Some(&format!("Alt+{}", index + 1)));
            controls.append(button);
        }
        tools[tool.index()].set_active(true);
        let color = gtk::ColorButton::new();
        color.set_tooltip_text(Some("Annotation color"));
        let width = gtk::SpinButton::with_range(1.0, 32.0, 1.0);
        let opacity = gtk::SpinButton::with_range(10.0, 100.0, 5.0);
        let width_label = gtk::Label::new(Some("Width / block (px)"));
        let opacity_label = gtk::Label::new(Some("Opacity (%)"));
        controls.append(&color);
        controls.append(&width_label);
        controls.append(&width);
        controls.append(&opacity_label);
        controls.append(&opacity);
        controls.set_margin_start(10);
        controls.set_margin_end(10);
        controls.set_margin_top(8);
        controls.set_margin_bottom(8);
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .child(&controls)
            .build();
        let canvas = gtk::DrawingArea::builder()
            .hexpand(true)
            .vexpand(true)
            .build();
        let status = gtk::Label::new(Some("Click Capture to take a screenshot."));
        status.set_wrap(true);
        status.set_margin_top(8);
        status.set_margin_bottom(8);
        let layout = gtk::Box::new(gtk::Orientation::Vertical, 0);
        layout.append(&header);
        layout.append(&canvas);
        layout.append(&scroller);
        layout.append(&status);
        window.set_child(Some(&layout));

        let editor = Rc::new(Self {
            window,
            header,
            scroller,
            canvas,
            status,
            capture_button,
            shortcut_button,
            shortcut_stop: RefCell::new(None),
            save_button,
            copy_button,
            undo_button,
            tools,
            color,
            width,
            opacity,
            scene: RefCell::new(None),
            previous_scene: RefCell::new(None),
            config,
            settings: RefCell::new(settings),
            tool: Cell::new(tool),
            busy: Cell::new(false),
            selecting: Cell::new(false),
            syncing_style: Cell::new(false),
            drag_origin: Cell::new(None),
        });
        editor.connect();
        editor.sync_style();
        editor.refresh_buttons();
        if editor.settings.borrow().saved.wayland_shortcut_enabled == Some(true) {
            editor.bind_shortcut(false);
        }
        editor
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.capture_button.connect_clicked(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.capture();
            }
        });
        let weak = Rc::downgrade(self);
        self.shortcut_button.connect_clicked(move |_| {
            if let Some(editor) = weak.upgrade() {
                if let Some(stop) = editor.shortcut_stop.borrow().as_ref() {
                    editor.shortcut_button.set_sensitive(false);
                    editor.remember_shortcut(false);
                    stop.abort();
                    return;
                }
                editor.bind_shortcut(true);
            }
        });
        let weak = Rc::downgrade(self);
        self.save_button.connect_clicked(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.save();
            }
        });
        let weak = Rc::downgrade(self);
        self.copy_button.connect_clicked(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.copy(true);
            }
        });
        let weak = Rc::downgrade(self);
        self.undo_button.connect_clicked(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.undo();
            }
        });
        for (index, button) in self.tools.iter().enumerate() {
            let weak = Rc::downgrade(self);
            button.connect_toggled(move |button| {
                if let Some(editor) = weak.upgrade().filter(|_| button.is_active()) {
                    editor.tool.set(Tool::ALL[index]);
                    editor.sync_style();
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.color.connect_color_set(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.read_style();
            }
        });
        let weak = Rc::downgrade(self);
        self.width.connect_value_changed(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.read_style();
            }
        });
        let weak = Rc::downgrade(self);
        self.opacity.connect_value_changed(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.read_style();
            }
        });
        let weak = Rc::downgrade(self);
        self.canvas.set_draw_func(move |_, context, width, height| {
            if let Some(editor) = weak.upgrade() {
                if let Err(error) = editor.draw(context, width, height) {
                    eprintln!("SleipnirCapture: {error}");
                }
            }
        });

        let drag = gtk::GestureDrag::builder().button(1).build();
        let weak = Rc::downgrade(self);
        drag.connect_drag_begin(move |_, x, y| {
            if let Some(editor) = weak.upgrade() {
                editor.drag_origin.set(Some((x, y)));
                editor.drag_begin(x, y);
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_update(move |_, dx, dy| {
            if let Some(editor) = weak.upgrade() {
                if let Some((x, y)) = editor.drag_origin.get() {
                    editor.drag_update(x + dx, y + dy, false);
                }
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_end(move |_, dx, dy| {
            if let Some(editor) = weak.upgrade() {
                if let Some((x, y)) = editor.drag_origin.take() {
                    editor.drag_update(x + dx, y + dy, true);
                }
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_cancel(move |_, _| {
            if let Some(editor) = weak.upgrade() {
                editor.cancel_drag();
            }
        });
        self.canvas.add_controller(drag);
        let cancel = gtk::GestureClick::builder().button(3).build();
        let weak = Rc::downgrade(self);
        cancel.connect_pressed(move |_, _, _, _| {
            if let Some(editor) = weak.upgrade().filter(|editor| editor.selecting.get()) {
                editor.cancel_selection();
            }
        });
        self.canvas.add_controller(cancel);

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            let Some(editor) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if editor.selecting.get() {
                if key == gdk::Key::Escape {
                    editor.cancel_selection();
                    return glib::Propagation::Stop;
                }
                return glib::Propagation::Proceed;
            }
            let control = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
            let alt = modifiers.contains(gdk::ModifierType::ALT_MASK);
            match (
                control,
                alt,
                key.to_unicode().map(|ch| ch.to_ascii_lowercase()),
            ) {
                (true, false, Some('s')) => editor.save(),
                (true, false, Some('c')) => editor.copy(true),
                (true, false, Some('z')) => editor.undo(),
                (true, false, Some('n')) => editor.capture(),
                (false, true, Some(digit @ '1'..='5')) => {
                    editor.tools[(digit as u8 - b'1') as usize].set_active(true)
                }
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        self.window.add_controller(keys);
    }

    fn capture(self: &Rc<Self>) {
        self.capture_with_token(None);
    }

    fn capture_with_token(self: &Rc<Self>, token: Option<String>) {
        if self.selecting.get() {
            self.window.present();
            return;
        }
        if self.busy.replace(true) {
            return;
        }
        self.refresh_buttons();
        self.window.set_visible(false);
        let hold = self.window.application().map(|app| app.hold());
        let editor = Rc::clone(self);
        glib::spawn_future_local(async move {
            // Give the compositor a frame to remove our own editor before requesting a screenshot.
            glib::timeout_future(std::time::Duration::from_millis(150)).await;
            match screenshot().await {
                Ok(Some(scene)) => {
                    *editor.previous_scene.borrow_mut() = editor.scene.replace(Some(scene));
                    editor.set_selecting(true);
                    editor.canvas.queue_draw();
                }
                Ok(None) => editor.status.set_text("Capture cancelled."),
                Err(error) => editor
                    .status
                    .set_text(&format!("Could not capture the desktop. {error}")),
            }
            editor.busy.set(false);
            editor.refresh_buttons();
            if let Some(token) = token.as_deref() {
                editor.window.set_startup_id(token);
            }
            editor.window.present();
            drop(hold);
        });
    }

    fn set_selecting(&self, selecting: bool) {
        self.selecting.set(selecting);
        self.header.set_visible(!selecting);
        self.scroller.set_visible(!selecting);
        self.status.set_visible(!selecting);
        self.canvas
            .set_cursor_from_name(selecting.then_some("crosshair"));
        if selecting {
            self.window.fullscreen();
        } else {
            self.window.unfullscreen();
        }
    }

    fn cancel_selection(&self) {
        self.cancel_drag();
        self.scene.replace(self.previous_scene.borrow_mut().take());
        self.set_selecting(false);
        self.status.set_text("Capture cancelled.");
        self.refresh_buttons();
        self.canvas.queue_draw();
    }

    fn bind_shortcut(self: &Rc<Self>, configure: bool) {
        self.shortcut_button.set_sensitive(false);
        let (stop, stopped) = AbortHandle::new_pair();
        *self.shortcut_stop.borrow_mut() = Some(stop);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = listen_for_capture(&weak, configure, stopped).await;
            if let Some(editor) = weak.upgrade() {
                editor.shortcut_stop.borrow_mut().take();
                editor.shortcut_button.set_label("Global Shortcut…");
                editor.shortcut_button.set_sensitive(true);
                match result {
                    Ok(()) => editor.status.set_text("Global capture shortcut disabled."),
                    Err(error) => editor.status.set_text(&format!(
                        "{error} You can also bind SleipnirCapture --capture in your desktop settings."
                    )),
                }
            }
        });
    }

    fn remember_shortcut(&self, enabled: bool) {
        let mut settings = self.settings.borrow_mut();
        if settings.saved.wayland_shortcut_enabled == Some(enabled) {
            return;
        }
        settings.saved.wayland_shortcut_enabled = Some(enabled);
        if let Err(error) = settings.saved.write(&self.config) {
            eprintln!("SleipnirCapture: Could not remember the global shortcut setting: {error}");
        }
    }

    fn save(self: &Rc<Self>) {
        if self.busy.get() {
            return;
        }
        let Some(image) = self
            .scene
            .borrow()
            .as_ref()
            .and_then(|scene| scene.annotation.as_ref())
            .map(|annotation| annotation.image().clone())
        else {
            return;
        };
        self.busy.set(true);
        self.refresh_buttons();
        let config = self.config.clone();
        let options = self.settings.borrow().save.clone();
        let editor = Rc::clone(self);
        glib::spawn_future_local(async move {
            let outcome = gio::spawn_blocking(move || {
                output::save(&image, &options, &config).map_err(|error| error.to_string())
            })
            .await;
            match outcome {
                Ok(Ok(Some(path))) => editor.status.set_text(&format!("Saved {}", path.display())),
                Ok(Ok(None)) => editor.status.set_text("Save cancelled."),
                Ok(Err(error)) => editor
                    .status
                    .set_text(&format!("Could not save PNG. {error}")),
                Err(_) => editor.status.set_text("Could not finish saving PNG."),
            }
            editor.busy.set(false);
            editor.refresh_buttons();
        });
    }

    fn refresh_buttons(&self) {
        let editable = self
            .scene
            .borrow()
            .as_ref()
            .is_some_and(|scene| scene.annotation.is_some());
        self.capture_button.set_sensitive(!self.busy.get());
        for button in [&self.save_button, &self.copy_button, &self.undo_button] {
            button.set_sensitive(editable && !self.busy.get());
        }
    }

    fn sync_style(&self) {
        self.syncing_style.set(true);
        let tool = self.tool.get();
        let style = self.settings.borrow().styles[tool.index()];
        let [_, red, green, blue] = style.rgb.to_be_bytes();
        self.color.set_rgba(&gdk::RGBA::new(
            f32::from(red) / 255.0,
            f32::from(green) / 255.0,
            f32::from(blue) / 255.0,
            1.0,
        ));
        self.width
            .set_range(if tool == Tool::Mosaic { 2.0 } else { 1.0 }, 32.0);
        self.width.set_value(f64::from(style.width));
        self.opacity.set_value(f64::from(style.opacity));
        self.color.set_sensitive(tool != Tool::Mosaic);
        self.opacity.set_sensitive(tool != Tool::Mosaic);
        self.syncing_style.set(false);
    }

    fn read_style(&self) {
        if self.syncing_style.get() {
            return;
        }
        let tool = self.tool.get();
        let mut settings = self.settings.borrow_mut();
        let style = &mut settings.styles[tool.index()];
        let color = self.color.rgba();
        let byte = |value: f32| (value * 255.0).round() as u8;
        style.rgb = u32::from_be_bytes([
            0,
            byte(color.red()),
            byte(color.green()),
            byte(color.blue()),
        ]);
        style.width = self.width.value_as_int() as u8;
        style.opacity = self.opacity.value_as_int() as u8;
        let style = *style;
        settings.saved.record(tool, style);
        if let Err(error) = settings.saved.write(&self.config) {
            eprintln!("SleipnirCapture: Could not save style: {error}");
        }
    }

    fn copy(&self, show_status: bool) {
        let scene = self.scene.borrow();
        let Some(image) = scene
            .as_ref()
            .and_then(|scene| scene.annotation.as_ref())
            .map(Annotation::image)
        else {
            return;
        };
        let rgba: Vec<_> = image
            .pixels
            .iter()
            .flat_map(|pixel| {
                let [_, red, green, blue] = pixel.to_be_bytes();
                [red, green, blue, 255]
            })
            .collect();
        let texture = gdk::MemoryTexture::new(
            image.width,
            image.height,
            gdk::MemoryFormat::R8g8b8a8,
            &glib::Bytes::from_owned(rgba),
            image.width as usize * 4,
        );
        self.window.clipboard().set_texture(&texture);
        if show_status {
            self.status
                .set_text("Image copied. Switch to another app to paste.");
        }
    }

    fn undo(&self) {
        let changed = self.scene.borrow_mut().as_mut().is_some_and(|scene| {
            scene
                .annotation
                .as_mut()
                .is_some_and(|annotation| annotation.undo(&scene.image))
        });
        if changed {
            self.canvas.queue_draw();
            self.copy(false);
        }
    }

    fn drag_begin(&self, x: f64, y: f64) {
        if self.busy.get() {
            return;
        }
        let mut scene = self.scene.borrow_mut();
        let Some(scene) = scene.as_mut() else { return };
        let point = self.position(&scene.image, x, y);
        if !scene.image.bounds().contains(point) {
            return;
        }
        scene.pointer = point;
        scene.dragging = match scene.annotation.as_mut() {
            Some(annotation) => {
                if annotation.start_reframe(point) {
                    true
                } else if annotation.rect().contains(point) {
                    let tool = self.tool.get();
                    annotation.start_stroke(
                        point,
                        tool,
                        self.settings.borrow().styles[tool.index()],
                    );
                    true
                } else {
                    false
                }
            }
            None => {
                scene.anchor = Some(point);
                true
            }
        };
        self.canvas.queue_draw();
    }

    fn cancel_drag(&self) {
        self.drag_origin.set(None);
        if let Some(scene) = self.scene.borrow_mut().as_mut() {
            scene.dragging = false;
            scene.anchor = None;
            if let Some(annotation) = scene.annotation.as_mut() {
                annotation.cancel_stroke();
                annotation.cancel_reframe(&scene.image);
            }
        }
        self.canvas.queue_draw();
    }

    fn drag_update(&self, x: f64, y: f64, finished: bool) {
        let mut state = self.scene.borrow_mut();
        let Some(scene) = state.as_mut().filter(|scene| scene.dragging) else {
            return;
        };
        let point = self.position(&scene.image, x, y);
        scene.pointer = scene.image.bounds().clamp(point);
        let mut changed = false;
        if let Some(annotation) = scene.annotation.as_mut() {
            if finished {
                let (reframed, _) = annotation.finish_reframe(point, &scene.image);
                changed = annotation.commit(point).is_some() || reframed;
            } else if annotation.has_live_stroke() {
                annotation.update_stroke(point);
            } else {
                annotation.preview_reframe(point, &scene.image);
            }
        } else if finished {
            scene.annotation = scene.anchor.take().and_then(|start| {
                Annotation::from_selection(
                    &scene.image,
                    start,
                    point,
                    self.settings.borrow().appearance.outline_px,
                )
            });
            changed = scene.annotation.is_some();
            if changed {
                self.status
                    .set_text("Draw on the selection or use Copy and Save As.");
            }
        }
        scene.dragging = !finished;
        drop(state);
        if changed && self.selecting.get() {
            self.previous_scene.borrow_mut().take();
            self.set_selecting(false);
        }
        self.canvas.queue_draw();
        if changed {
            self.refresh_buttons();
            self.copy(false);
        }
    }

    fn position(&self, image: &Image, x: f64, y: f64) -> Point {
        let (scale, offset_x, offset_y) =
            viewport(image, self.canvas.width(), self.canvas.height());
        Point {
            x: ((x - offset_x) / scale).floor() as i32,
            y: ((y - offset_y) / scale).floor() as i32,
        }
    }

    fn draw(&self, ctx: &cairo::Context, width: i32, height: i32) -> Result<()> {
        let scene = self.scene.borrow();
        let Some(scene) = scene.as_ref() else {
            return Ok(());
        };
        let (scale, x, y) = viewport(&scene.image, width, height);
        if self.selecting.get() {
            ctx.set_source_rgb(0.0, 0.0, 0.0);
            ctx.paint()?;
        }
        ctx.translate(x, y);
        ctx.scale(scale, scale);
        let screen = scene.image.bounds();
        path(ctx, screen);
        ctx.clip();
        ctx.set_source_surface(&scene.background, 0.0, 0.0)?;
        ctx.paint()?;
        let appearance = self.settings.borrow().appearance;
        ctx.set_source_rgba(0.0, 0.0, 0.0, f64::from(appearance.dim_percent) / 100.0);
        ctx.paint()?;
        let selected = if let Some(annotation) = &scene.annotation {
            let preview = annotation.preview();
            let surface = image_surface(preview.as_ref().unwrap_or_else(|| annotation.image()))?;
            let rect = annotation.rect();
            ctx.set_source_surface(surface, f64::from(rect.x), f64::from(rect.y))?;
            Some(rect)
        } else {
            let rect = scene
                .anchor
                .map(|anchor| Rect::between(anchor, scene.pointer));
            ctx.set_source_surface(&scene.background, 0.0, 0.0)?;
            rect
        };
        if let Some(rect) = selected {
            path(ctx, rect);
            ctx.fill()?;
            ctx.set_source_rgb(0.33, 0.84, 0.80);
            ctx.set_line_width(f64::from(appearance.outline_px));
            ctx.set_dash(&[6.0, 6.0], 0.0);
            path(ctx, rect);
            ctx.stroke()?;
            if let Some(annotation) = &scene.annotation {
                for handle in annotation.handle_bars() {
                    path(ctx, handle);
                }
                ctx.fill()?;
            }
        }
        Ok(())
    }
}

async fn listen_for_capture(
    editor: &Weak<Editor>,
    configure: bool,
    stopped: AbortRegistration,
) -> Result<()> {
    let portal = GlobalShortcuts::new().await?;
    let session = portal.create_session().await?;
    let outcome = async {
        let shortcuts = portal.list_shortcuts(&session).await?.response()?;
        let existing = shortcuts
            .shortcuts()
            .iter()
            .any(|shortcut| shortcut.id() == CAPTURE_SHORTCUT && !shortcut.trigger_description().is_empty());
        if !existing && !configure {
            return Err("The desktop no longer has a capture shortcut. Click Global Shortcut to assign one.".into());
        }
        let activated = portal.receive_activated().await?;
        let closed = session.receive_closed().await?;
        // Listing can return assignments from a previous session. Bind the
        // action to this session to start receiving activations again.
        let capture = NewShortcut::new(CAPTURE_SHORTCUT, "Capture a region")
            .preferred_trigger((!existing).then_some("CTRL+SHIFT+F2"));
        let bound = portal.bind_shortcuts(&session, &[capture], None).await?.response()?;
        let trigger = bound.shortcuts().iter()
            .find(|shortcut| shortcut.id() == CAPTURE_SHORTCUT && !shortcut.trigger_description().is_empty())
            .ok_or("The desktop did not assign a capture shortcut.")?
            .trigger_description();
        pin_mut!(closed);
        if let Some(editor) = editor.upgrade() {
            editor.remember_shortcut(true);
            editor.shortcut_button.set_label("Disable Global Shortcut");
            editor.shortcut_button.set_sensitive(true);
            editor
                .status
                .set_text(&format!("Global capture shortcut: {trigger}"));
        }
        let stop = Abortable::new(std::future::pending::<()>(), stopped);
        let events = activated.take_until(closed.next()).take_until(stop);
        pin_mut!(events);
        while let Some(event) = events.next().await {
            let Some(editor) = editor.upgrade() else {
                return Ok(());
            };
            if event.shortcut_id() == CAPTURE_SHORTCUT {
                let token = event
                    .options()
                    .get("activation_token")
                    .and_then(|value| value.downcast_ref::<&str>().ok())
                    .map(str::to_owned);
                editor.capture_with_token(token);
            }
        }
        if events.is_stopped() {
            Ok(())
        } else {
            Err("The desktop closed the global shortcut session.".into())
        }
    }
    .await;
    let _ = session.close().await;
    outcome
}

fn viewport(image: &Image, width: i32, height: i32) -> (f64, f64, f64) {
    let (width, height) = (f64::from(width.max(1)), f64::from(height.max(1)));
    let (iw, ih) = (f64::from(image.width), f64::from(image.height));
    let scale = (width / iw).min(height / ih);
    (
        scale,
        (width - iw * scale) / 2.0,
        (height - ih * scale) / 2.0,
    )
}

fn path(ctx: &cairo::Context, rect: Rect) {
    ctx.rectangle(
        f64::from(rect.x),
        f64::from(rect.y),
        f64::from(rect.w),
        f64::from(rect.h),
    );
}

fn image_surface(image: &Image) -> Result<cairo::ImageSurface> {
    let bytes: Vec<_> = image
        .pixels
        .iter()
        .flat_map(|pixel| pixel.to_ne_bytes())
        .collect();
    Ok(cairo::ImageSurface::create_for_data(
        bytes,
        cairo::Format::Rgb24,
        image.width,
        image.height,
        image.width * 4,
    )?)
}

async fn screenshot() -> Result<Option<Scene>> {
    let result = match Screenshot::request().interactive(false).send().await {
        Ok(request) => request.response(),
        Err(error) => Err(error),
    };
    let screenshot = match result {
        Ok(screenshot) => screenshot,
        Err(
            ashpd::Error::Response(ResponseError::Cancelled)
            | ashpd::Error::Portal(ashpd::PortalError::Cancelled(_)),
        ) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let path = screenshot
        .uri()
        .to_file_path()
        .map_err(|()| "The screenshot portal returned a non-local file.")?;
    let image = read_image(&path)?;
    let background = image_surface(&image)?;
    Ok(Some(Scene {
        image,
        background,
        annotation: None,
        anchor: None,
        pointer: Point::default(),
        dragging: false,
    }))
}

fn read_image(path: &Path) -> Result<Image> {
    let pixbuf = gdk_pixbuf::Pixbuf::from_file(path)?;
    let width = pixbuf.width();
    let height = pixbuf.height();
    let stride = pixbuf.rowstride() as usize;
    let channels = pixbuf.n_channels() as usize;
    let bytes = pixbuf.read_pixel_bytes();
    let mut pixels = Vec::with_capacity(width as usize * height as usize);
    for y in 0..height as usize {
        for rgb in bytes[y * stride..y * stride + width as usize * channels].chunks_exact(channels)
        {
            pixels.push(u32::from_be_bytes([0, rgb[0], rgb[1], rgb[2]]));
        }
    }
    Ok(Image {
        width,
        height,
        pixels,
    })
}
