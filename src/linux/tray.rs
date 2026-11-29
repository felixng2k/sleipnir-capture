use std::io::Cursor as Bytes;
use std::path::Path;

use sleipnir_capture::image::{Image, Point, Rect};
use x11rb::connection::Connection;
use x11rb::protocol::{Event, xproto::*};
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{COPY_DEPTH_FROM_PARENT, CURRENT_TIME, NONE};

use crate::capture_ui::Palette;

use super::display::{Display, Surface};
use super::keys::{ESCAPE, Keys};
use super::toolbar::Canvas;
use super::{Result, root_point};

const SIZE: u16 = 24;
const ROW: i32 = 24;
const MENU_W: i32 = 252;
const MENU_H: i32 = 4 * ROW + 8;

pub enum TrayAction {
    Capture,
    Config,
    ToggleAutostart,
    Exit,
}

pub struct Tray {
    selection: Atom,
    opcode: Atom,
    manager: Atom,
    xembed_info: Atom,
    owner: Window,
    window: Window,
    icon: IconImage,
    popup: Option<TrayMenu>,
}

impl Tray {
    pub fn available(&self) -> bool {
        self.window != NONE
    }

    pub fn new(display: &Display) -> Result<Self> {
        let conn = &display.conn;
        let atom =
            |name: &[u8]| -> Result<Atom> { Ok(conn.intern_atom(false, name)?.reply()?.atom) };
        let mut tray = Self {
            selection: atom(format!("_NET_SYSTEM_TRAY_S{}", display.screen_number).as_bytes())?,
            opcode: atom(b"_NET_SYSTEM_TRAY_OPCODE")?,
            manager: atom(b"MANAGER")?,
            xembed_info: atom(b"_XEMBED_INFO")?,
            owner: NONE,
            window: NONE,
            icon: IconImage::load()?,
            popup: None,
        };
        conn.change_window_attributes(
            display.root,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY),
        )?
        .check()?;
        tray.dock(display)?;
        Ok(tray)
    }

    fn dock(&mut self, display: &Display) -> Result<()> {
        let conn = &display.conn;
        let owner = conn.get_selection_owner(self.selection)?.reply()?.owner;
        if self.owner == owner && self.window != NONE {
            return Ok(());
        }
        if self.window != NONE {
            let _ = conn
                .destroy_window(std::mem::replace(&mut self.window, NONE))?
                .check();
        }
        self.owner = owner;
        if owner == NONE {
            return Ok(());
        }
        let window = conn.generate_id()?;
        conn.create_window(
            COPY_DEPTH_FROM_PARENT,
            window,
            display.root,
            0,
            0,
            SIZE,
            SIZE,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new()
                .background_pixmap(BackPixmap::PARENT_RELATIVE)
                .cursor(display.cursors.arrow)
                .event_mask(
                    EventMask::EXPOSURE
                        | EventMask::BUTTON_PRESS
                        | EventMask::BUTTON_RELEASE
                        | EventMask::STRUCTURE_NOTIFY,
                ),
        )?
        .check()?;
        let docked = (|| -> Result<()> {
            conn.change_property32(
                PropMode::REPLACE,
                window,
                self.xembed_info,
                self.xembed_info,
                &[0, 1],
            )?
            .check()?;
            conn.change_property8(
                PropMode::REPLACE,
                window,
                AtomEnum::WM_NAME,
                AtomEnum::STRING,
                b"SleipnirCapture Tray",
            )?
            .check()?;
            let event =
                ClientMessageEvent::new(32, owner, self.opcode, [CURRENT_TIME, 0, window, 0, 0]);
            conn.send_event(false, owner, EventMask::NO_EVENT, event)?
                .check()?;
            Ok(())
        })();
        if let Err(error) = docked {
            conn.destroy_window(window)?;
            return Err(error);
        }
        self.window = window;
        Ok(())
    }

    pub fn event(
        &mut self,
        display: &Display,
        keys: &Keys,
        event: &Event,
        palette: &Palette,
        autostart: &Path,
        hotkey: &str,
    ) -> Result<Option<TrayAction>> {
        match event {
            Event::ClientMessage(event)
                if event.window == display.root
                    && event.type_ == self.manager
                    && event.format == 32
                    && event.data.as_data32()[1] == self.selection =>
            {
                self.dock(display)?
            }
            Event::DestroyNotify(event) if event.window == self.window => {
                self.window = NONE;
                self.close_menu(display)?;
            }
            Event::Expose(event) if event.window == self.window && event.count == 0 => {
                let size = display.conn.get_geometry(self.window)?.reply()?;
                self.icon
                    .paint(display, self.window, size.width, size.height, palette.panel)?;
            }
            _ => {}
        }
        if let Some(popup) = self.popup.as_mut() {
            let action = match event {
                Event::MotionNotify(event) if event.event == popup.window => {
                    popup.hovered = popup.row(root_point(event.root_x, event.root_y));
                    popup.paint(display, palette, autostart.is_file(), hotkey)?;
                    return Ok(None);
                }
                Event::ButtonPress(event) if event.event == popup.window => {
                    popup.row(root_point(event.root_x, event.root_y))
                }
                Event::KeyPress(event) if event.event == popup.window => {
                    match keys.symbol(event.detail) {
                        ESCAPE => None,
                        0xff52 | 0xff54 if !popup.about => {
                            let up = keys.symbol(event.detail) == 0xff52;
                            popup.hovered =
                                Some(popup.hovered.map_or(if up { 3 } else { 0 }, |index| {
                                    (index + if up { 3 } else { 1 }) % 4
                                }));
                            popup.paint(display, palette, autostart.is_file(), hotkey)?;
                            return Ok(None);
                        }
                        0xff0d | 0xff8d => popup.hovered,
                        _ => return Ok(None),
                    }
                }
                _ => return Ok(None),
            };
            if !popup.about && action == Some(2) {
                popup.about = true;
                popup.hovered = None;
                popup.paint(display, palette, autostart.is_file(), hotkey)?;
                return Ok(None);
            }
            let result = if popup.about {
                None
            } else {
                match action {
                    Some(0) => Some(TrayAction::Config),
                    Some(1) => Some(TrayAction::ToggleAutostart),
                    Some(3) => Some(TrayAction::Exit),
                    _ => None,
                }
            };
            self.close_menu(display)?;
            return Ok(result);
        }
        if let Event::ButtonRelease(event) = event {
            if event.event == self.window {
                if event.detail == 1 {
                    return Ok(Some(TrayAction::Capture));
                }
                if event.detail == 3 {
                    self.popup = Some(TrayMenu::open(
                        display,
                        root_point(event.root_x, event.root_y),
                        palette,
                        autostart.is_file(),
                        hotkey,
                    )?);
                }
            }
        }
        Ok(None)
    }

    fn close_menu(&mut self, display: &Display) -> Result<()> {
        if let Some(popup) = self.popup.take() {
            display.conn.ungrab_pointer(CURRENT_TIME)?;
            display.conn.ungrab_keyboard(CURRENT_TIME)?;
            display.conn.destroy_window(popup.window)?;
        }
        Ok(())
    }
}

struct TrayMenu {
    window: Window,
    buffer: Surface,
    bounds: Rect,
    hovered: Option<usize>,
    about: bool,
}

impl TrayMenu {
    fn open(
        display: &Display,
        point: Point,
        palette: &Palette,
        autostart: bool,
        hotkey: &str,
    ) -> Result<Self> {
        let screen = display.conn.get_geometry(display.root)?.reply()?;
        let w = MENU_W.min(i32::from(screen.width));
        let h = MENU_H.min(i32::from(screen.height));
        let x = point.x.clamp(0, i32::from(screen.width) - w);
        let y = point.y.clamp(0, i32::from(screen.height) - h);
        let buffer = display.pixmap(w, h)?;
        let mut popup = Self {
            window: NONE,
            buffer,
            bounds: Rect { x, y, w, h },
            hovered: None,
            about: false,
        };
        popup.paint_buffer(display, palette, autostart, hotkey)?;
        popup.window =
            display.map_popup(&popup.buffer, Point { x, y }, b"SleipnirCapture Tray Menu")?;
        let grab = (|| -> Result<()> {
            display.grab_pointer(popup.window)?;
            let reply = display
                .conn
                .grab_keyboard(
                    false,
                    popup.window,
                    CURRENT_TIME,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                )?
                .reply()?;
            if reply.status != GrabStatus::SUCCESS {
                return Err(
                    "Could not open tray menu while another window owns the keyboard.".into(),
                );
            }
            Ok(())
        })();
        if let Err(error) = grab {
            // Destroying the menu releases any grabs on it.
            display.conn.destroy_window(popup.window)?;
            return Err(error);
        }
        Ok(popup)
    }

    fn row(&self, point: Point) -> Option<usize> {
        let y = point.y - self.bounds.y - 4;
        (self.bounds.contains(point) && (0..ROW * 4).contains(&y)).then_some((y / ROW) as usize)
    }

    fn client(&self) -> Rect {
        Rect {
            w: self.bounds.w,
            h: self.bounds.h,
            ..Rect::default()
        }
    }

    fn paint_buffer(
        &self,
        display: &Display,
        palette: &Palette,
        autostart: bool,
        hotkey: &str,
    ) -> Result<()> {
        let canvas = Canvas {
            display,
            surface: self.buffer.id,
        };
        let rect = self.client();
        canvas.fill(rect, palette.panel)?;
        canvas.frame(rect, palette.edge)?;
        let version = concat!("SleipnirCapture ", env!("CARGO_PKG_VERSION"));
        let shortcut = format!("Capture: {hotkey}");
        let labels = if self.about {
            [
                version,
                shortcut.as_str(),
                "Linux X11",
                "Click or press Esc to close",
            ]
        } else {
            ["Config", "Auto start at login", "About", "Exit"]
        };
        for (index, label) in labels.into_iter().enumerate() {
            let row = Rect {
                x: 4,
                y: 4 + index as i32 * ROW,
                w: rect.w - 8,
                h: ROW,
            };
            let background = if self.hovered == Some(index) && !self.about {
                palette.hover
            } else {
                palette.panel
            };
            canvas.fill(row, background)?;
            canvas.label(
                Rect {
                    x: 24,
                    w: row.w - 24,
                    ..row
                },
                label,
                false,
                palette.ink,
                background,
            )?;
            if !self.about && index == 1 && autostart {
                let y = row.y + ROW / 2;
                canvas.line(
                    &[
                        Point { x: 9, y },
                        Point { x: 12, y: y + 3 },
                        Point { x: 18, y: y - 4 },
                    ],
                    1,
                    palette.ink,
                )?;
            }
        }
        Ok(())
    }

    fn paint(
        &self,
        display: &Display,
        palette: &Palette,
        autostart: bool,
        hotkey: &str,
    ) -> Result<()> {
        self.paint_buffer(display, palette, autostart, hotkey)?;
        display.copy(
            self.buffer.id,
            self.window,
            self.client(),
            Point { x: 0, y: 0 },
        )
    }
}

struct IconImage {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}

impl IconImage {
    fn load() -> Result<Self> {
        let bytes = include_bytes!("../sleipnir-tray.png");
        let mut png = png::Decoder::new(Bytes::new(bytes)).read_info()?;
        let mut pixels = vec![0; png.output_buffer_size().ok_or("Invalid tray icon size.")?];
        let image = png.next_frame(&mut pixels)?;
        if image.color_type != png::ColorType::Rgba || image.bit_depth != png::BitDepth::Eight {
            return Err("The tray icon must be an 8-bit RGBA PNG.".into());
        }
        Ok(Self {
            width: image.width as usize,
            height: image.height as usize,
            pixels,
        })
    }

    fn paint(
        &self,
        display: &Display,
        window: Window,
        width: u16,
        height: u16,
        background: u32,
    ) -> Result<()> {
        display.conn.clear_area(false, window, 0, 0, 0, 0)?;
        let size = usize::from(width.min(height)).min(self.width);
        let [_, br, bg, bb] = background.to_be_bytes();
        let pixels = (0..size)
            .flat_map(|y| {
                (0..size).map(move |x| {
                    let index = 4 * (y * self.height / size * self.width + x * self.width / size);
                    let alpha = u32::from(self.pixels[index + 3]);
                    let blend = |offset, background| {
                        ((u32::from(self.pixels[index + offset]) * alpha
                            + u32::from(background) * (255 - alpha))
                            / 255) as u8
                    };
                    u32::from_be_bytes([0, blend(0, br), blend(1, bg), blend(2, bb)])
                })
            })
            .collect();
        let size = size as i32;
        display.put(
            window,
            &Image {
                width: size,
                height: size,
                pixels,
            },
            Point {
                x: (i32::from(width) - size) / 2,
                y: (i32::from(height) - size) / 2,
            },
        )
    }
}
