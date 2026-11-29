use std::io;
use std::rc::Rc;

use sleipnir_capture::image::{Image, Point, Rect};
use x11rb::connection::Connection;
use x11rb::image::{Image as XImage, PixelLayout};
use x11rb::protocol::shape::ConnectionExt as _;
use x11rb::protocol::xproto::*;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{COPY_DEPTH_FROM_PARENT, CURRENT_TIME, NONE};

use super::Result;

pub struct Display {
    pub conn: Rc<RustConnection>,
    pub root: Window,
    pub screen_number: usize,
    pub depth: u8,
    pub gc: Gcontext,
    pub cursors: Cursors,
    layout: PixelLayout,
}

impl Display {
    pub fn open() -> Result<Self> {
        let (conn, screen_number) = RustConnection::connect(None).map_err(|error| {
            io::Error::other(format!("Could not connect to the X11 display: {error}"))
        })?;
        conn.shape_query_version()?.reply()?;
        let screen = &conn.setup().roots[screen_number];
        let visual = screen
            .allowed_depths
            .iter()
            .flat_map(|depth| &depth.visuals)
            .find(|visual| visual.visual_id == screen.root_visual)
            .ok_or_else(|| io::Error::other("The X11 root visual is unavailable."))?;
        let layout = PixelLayout::from_visual_type(*visual)?;
        let cursors = Cursors::open(&conn)?;
        let gc = conn.generate_id()?;
        conn.create_gc(gc, screen.root, &CreateGCAux::new().graphics_exposures(0))?
            .check()?;
        let root = screen.root;
        let depth = screen.root_depth;
        Ok(Self {
            conn: Rc::new(conn),
            root,
            screen_number,
            depth,
            gc,
            cursors,
            layout,
        })
    }

    pub fn capture(&self) -> Result<Image> {
        let root = self.conn.get_geometry(self.root)?.reply()?;
        if root.width > i16::MAX as u16 || root.height > i16::MAX as u16 {
            return Err(io::Error::other(
                "The X11 desktop exceeds the supported coordinate range.",
            )
            .into());
        }
        let (image, _) = XImage::get(&*self.conn, self.root, 0, 0, root.width, root.height)?;
        let mut pixels = Vec::with_capacity(usize::from(root.width) * usize::from(root.height));
        for y in 0..root.height {
            for x in 0..root.width {
                let (red, green, blue) = self.layout.decode(image.get_pixel(x, y));
                pixels.push(u32::from_be_bytes([
                    0,
                    (red >> 8) as u8,
                    (green >> 8) as u8,
                    (blue >> 8) as u8,
                ]));
            }
        }
        Ok(Image {
            width: root.width.into(),
            height: root.height.into(),
            pixels,
        })
    }

    pub fn pixmap(&self, width: i32, height: i32) -> Result<Surface> {
        let id = self.conn.generate_id()?;
        self.conn
            .create_pixmap(self.depth, id, self.root, width as u16, height as u16)?
            .check()?;
        Ok(Surface {
            conn: Rc::clone(&self.conn),
            id,
            width,
            height,
        })
    }

    pub fn map_popup(&self, buffer: &Surface, at: Point, name: &[u8]) -> Result<Window> {
        let window = self.conn.generate_id()?;
        self.conn
            .create_window(
                COPY_DEPTH_FROM_PARENT,
                window,
                self.root,
                at.x as i16,
                at.y as i16,
                buffer.width as u16,
                buffer.height as u16,
                0,
                WindowClass::INPUT_OUTPUT,
                0,
                &CreateWindowAux::new()
                    .override_redirect(1)
                    .background_pixmap(buffer.id)
                    .cursor(self.cursors.arrow),
            )?
            .check()?;
        let mapped = (|| -> Result<()> {
            self.conn
                .change_property8(
                    PropMode::REPLACE,
                    window,
                    AtomEnum::WM_NAME,
                    AtomEnum::STRING,
                    name,
                )?
                .check()?;
            self.conn.map_window(window)?.check()?;
            Ok(())
        })();
        if let Err(error) = mapped {
            self.conn.destroy_window(window)?;
            return Err(error);
        }
        Ok(window)
    }

    pub fn grab_pointer(&self, window: Window) -> Result<()> {
        let grabbed = self
            .conn
            .grab_pointer(
                false,
                window,
                EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
                NONE,
                self.cursors.arrow,
                CURRENT_TIME,
            )?
            .reply()?;
        if grabbed.status != GrabStatus::SUCCESS {
            return Err("Could not open menu while another window owns the pointer.".into());
        }
        Ok(())
    }

    pub fn put(&self, drawable: Drawable, image: &Image, at: Point) -> Result<()> {
        let mut native = XImage::allocate_native(
            image.width as u16,
            image.height as u16,
            self.depth,
            self.conn.setup(),
        )?;
        for (y, row) in image.pixels.chunks_exact(image.width as usize).enumerate() {
            for (x, &pixel) in row.iter().enumerate() {
                native.put_pixel(x as u16, y as u16, self.color(pixel));
            }
        }
        native.put(&*self.conn, drawable, self.gc, at.x as i16, at.y as i16)?;
        Ok(())
    }

    fn color(&self, rgb: u32) -> u32 {
        let [_, red, green, blue] = rgb.to_be_bytes();
        self.layout.encode((
            u16::from(red) * 257,
            u16::from(green) * 257,
            u16::from(blue) * 257,
        ))
    }

    pub fn fill(&self, drawable: Drawable, rect: Rect, rgb: u32) -> Result<()> {
        if rect.w <= 0 || rect.h <= 0 {
            return Ok(());
        }
        self.conn
            .change_gc(self.gc, &ChangeGCAux::new().foreground(self.color(rgb)))?;
        self.conn
            .poly_fill_rectangle(drawable, self.gc, &[rectangle(rect)])?;
        Ok(())
    }

    pub fn dashed_border(
        &self,
        drawable: Drawable,
        frame: Rect,
        width: i32,
        dark: u32,
        accent: u32,
    ) -> Result<()> {
        self.conn.change_gc(
            self.gc,
            &ChangeGCAux::new()
                .foreground(self.color(accent))
                .background(self.color(dark))
                .line_width(width as u32)
                .line_style(LineStyle::DOUBLE_DASH),
        )?;
        self.conn.set_dashes(self.gc, 0, &[6, 6])?;
        let rect = frame.expanded(-(width / 2));
        self.conn.poly_rectangle(
            drawable,
            self.gc,
            &[rectangle(Rect {
                w: rect.w - 1,
                h: rect.h - 1,
                ..rect
            })],
        )?;
        Ok(())
    }

    pub fn solid_outline(&self, drawable: Drawable, rect: Rect, rgb: u32) -> Result<()> {
        if rect.w > 0 && rect.h > 0 {
            self.stroke(1, rgb)?;
            self.conn.poly_rectangle(
                drawable,
                self.gc,
                &[rectangle(Rect {
                    w: rect.w - 1,
                    h: rect.h - 1,
                    ..rect
                })],
            )?;
        }
        Ok(())
    }

    fn stroke(&self, width: u32, rgb: u32) -> Result<()> {
        self.conn.change_gc(
            self.gc,
            &ChangeGCAux::new()
                .foreground(self.color(rgb))
                .line_width(width)
                .line_style(LineStyle::SOLID),
        )?;
        Ok(())
    }

    pub fn line(&self, drawable: Drawable, points: &[Point], width: u32, rgb: u32) -> Result<()> {
        self.stroke(width, rgb)?;
        let points: Vec<_> = points
            .iter()
            .map(|point| x11rb::protocol::xproto::Point {
                x: point.x as i16,
                y: point.y as i16,
            })
            .collect();
        self.conn
            .poly_line(CoordMode::ORIGIN, drawable, self.gc, &points)?;
        Ok(())
    }

    pub fn ellipse(&self, drawable: Drawable, rect: Rect, width: u32, rgb: u32) -> Result<()> {
        self.stroke(width, rgb)?;
        self.conn.poly_arc(
            drawable,
            self.gc,
            &[Arc {
                x: rect.x as i16,
                y: rect.y as i16,
                width: rect.w as u16,
                height: rect.h as u16,
                angle1: 0,
                angle2: 360 * 64,
            }],
        )?;
        Ok(())
    }

    pub fn text(
        &self,
        drawable: Drawable,
        at: Point,
        label: &str,
        foreground: u32,
        background: u32,
    ) -> Result<()> {
        self.conn.change_gc(
            self.gc,
            &ChangeGCAux::new()
                .foreground(self.color(foreground))
                .background(self.color(background)),
        )?;
        let bytes: Vec<_> = label
            .chars()
            .map(|ch| u8::try_from(ch).unwrap_or(b'?'))
            .collect();
        self.conn
            .image_text8(drawable, self.gc, at.x as i16, at.y as i16, &bytes)?;
        Ok(())
    }

    pub fn copy(&self, from: Drawable, to: Drawable, rect: Rect, at: Point) -> Result<()> {
        self.conn.copy_area(
            from,
            to,
            self.gc,
            rect.x as i16,
            rect.y as i16,
            at.x as i16,
            at.y as i16,
            rect.w as u16,
            rect.h as u16,
        )?;
        Ok(())
    }
}

pub struct Cursors {
    pub arrow: Cursor,
    pub crosshair: Cursor,
    pub move_area: Cursor,
    pub horizontal: Cursor,
    pub vertical: Cursor,
    pub diagonal_down: Cursor,
    pub diagonal_up: Cursor,
}

impl Cursors {
    fn open(conn: &RustConnection) -> Result<Self> {
        // Standard X11 cursor-font glyphs. Each source is followed by its mask.
        let font = conn.generate_id()?;
        conn.open_font(font, b"cursor")?.check()?;
        let make = |glyph| -> Result<Cursor> {
            let cursor = conn.generate_id()?;
            conn.create_glyph_cursor(
                cursor,
                font,
                font,
                glyph,
                glyph + 1,
                0,
                0,
                0,
                u16::MAX,
                u16::MAX,
                u16::MAX,
            )?
            .check()?;
            Ok(cursor)
        };
        let cursors = Self {
            arrow: make(68)?,
            crosshair: make(34)?,
            move_area: make(52)?,
            horizontal: make(108)?,
            vertical: make(116)?,
            diagonal_down: make(14)?,
            diagonal_up: make(12)?,
        };
        conn.close_font(font)?;
        Ok(cursors)
    }
}

pub fn rectangle(rect: Rect) -> Rectangle {
    Rectangle {
        x: rect.x as i16,
        y: rect.y as i16,
        width: rect.w as u16,
        height: rect.h as u16,
    }
}

pub struct Surface {
    conn: Rc<RustConnection>,
    pub id: Pixmap,
    pub width: i32,
    pub height: i32,
}

impl Drop for Surface {
    fn drop(&mut self) {
        let _ = self.conn.free_pixmap(self.id);
    }
}
