use std::cell::RefCell;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::Graphics::Gdi::*;

use super::win;
use sleipnir_capture::annotation::Annotation;
use sleipnir_capture::image::{Image, Point, Rect, Style, Tool};
use sleipnir_capture::settings::Appearance;

use crate::capture_ui::{
    ACCENT, Action, BACKGROUND, Icon, MOSAIC_TILES, Palette, StyleControl, Toolbar, button_action,
    icon,
};

const EDGE: u32 = 0x414E60;
const TEXT: u32 = 0xEDF4FF;
const MUTED: u32 = 0xAABBD0;

pub struct Overlay {
    pub screen: Rect,
    pub frozen: Image,
    pub pointer: Point,
    pub tool: Tool,
    pub styles: [Style; Tool::ALL.len()],
    pub phase: Phase,
    appearance: Appearance,
    pub ocr_available: bool,
}

pub enum Phase {
    Select {
        dimmed: Image,
        anchor: Option<Point>,
        buffer: RefCell<Option<win::PaintBuffer>>,
    },
    Annotate(AnnotationView),
}

pub struct AnnotationView {
    pub session: Annotation,
    pub toolbar: Toolbar,
    pub pressed: Option<Action>,
    toolbar_buffer: RefCell<Option<win::PaintBuffer>>,
}

impl Overlay {
    pub fn new(
        screen: Rect,
        original: Image,
        tool: Tool,
        styles: [Style; Tool::ALL.len()],
        appearance: Appearance,
        ocr_available: bool,
    ) -> Self {
        let dimmed = original.dimmed(appearance.dim_percent);
        let cursor = win::cursor();
        let pointer = original.bounds().clamp(Point {
            x: cursor.x - screen.x,
            y: cursor.y - screen.y,
        });
        Self {
            screen,
            pointer,
            tool,
            styles,
            appearance,
            ocr_available,
            frozen: original,
            phase: Phase::Select {
                dimmed,
                anchor: None,
                buffer: RefCell::new(None),
            },
        }
    }

    pub fn finish_selection(&mut self, anchor: Point) -> bool {
        let Phase::Select { .. } = &self.phase else {
            return false;
        };
        let Some(session) = Annotation::from_selection(
            &self.frozen,
            anchor,
            self.pointer,
            self.appearance.outline_px,
        ) else {
            return false;
        };
        let toolbar = toolbar_for(session.rect(), self.screen, self.ocr_available);
        self.phase = Phase::Annotate(AnnotationView {
            session,
            toolbar,
            pressed: None,
            toolbar_buffer: RefCell::new(None),
        });
        true
    }

    pub fn paint(&self, dc: HDC) {
        match &self.phase {
            Phase::Select {
                dimmed,
                anchor,
                buffer,
            } => {
                let original = &self.frozen;
                let bounds = original.bounds();
                let selection = anchor.map(|anchor| Rect::between(anchor, self.pointer));
                let draw = |surface| {
                    win::draw_image(surface, dimmed, bounds);
                    if let Some(rect) = selection {
                        win::draw_with_clip(surface, rect, || {
                            win::draw_image(surface, original, bounds)
                        });
                        let width = self.appearance.outline_px;
                        win::dashed_border(
                            surface,
                            rect.expanded(width),
                            width,
                            BACKGROUND,
                            ACCENT,
                        );
                    }
                    self.paint_magnifier(surface, original, selection);
                };
                let mut buffer = buffer.borrow_mut();
                if buffer.is_none() {
                    *buffer = win::PaintBuffer::new(dc, bounds);
                }
                if let Some(buffer) = buffer.as_ref() {
                    buffer.paint(dc, draw);
                } else {
                    draw(dc);
                }
            }
            Phase::Annotate(annotation) => {
                let window = annotation.window_bounds();
                unsafe { SetViewportOrgEx(dc, -window.x, -window.y, null_mut()) };
                let session = &annotation.session;
                if win::visible(dc, session.rect()) {
                    let preview = session.preview();
                    let image = preview.as_ref().unwrap_or_else(|| session.image());
                    win::draw_image(dc, image, session.rect());
                }
                win::dashed_border(
                    dc,
                    session.frame_bounds(),
                    self.appearance.outline_px,
                    BACKGROUND,
                    ACCENT,
                );
                for bar in session.handle_bars() {
                    win::fill(dc, bar, ACCENT);
                    win::outline(dc, bar, BACKGROUND);
                }
                if win::visible(dc, annotation.toolbar.outer) {
                    let draw = |surface| annotation.toolbar.paint(surface, self, annotation);
                    let area = annotation.toolbar.outer;
                    let mut buffer = annotation.toolbar_buffer.borrow_mut();
                    if !buffer
                        .as_mut()
                        .is_some_and(|buffer| buffer.reposition(area))
                    {
                        *buffer = win::PaintBuffer::new(dc, area);
                    }
                    if let Some(buffer) = buffer.as_ref() {
                        buffer.paint(dc, draw);
                    } else {
                        draw(dc);
                    }
                }
            }
        }
    }

    fn paint_magnifier(&self, dc: HDC, image: &Image, selection: Option<Rect>) {
        const COLS: i32 = 17;
        const ROWS: i32 = 11;
        let p = self.pointer;
        let global = Point {
            x: p.x + self.screen.x,
            y: p.y + self.screen.y,
        };
        let (mut monitor, dpi) = win::monitor(global, false);
        monitor.x -= self.screen.x;
        monitor.y -= self.screen.y;
        let scale = |pixels: i32| pixels * dpi / 96;
        let cell = scale(9).max(1);
        let pad = scale(8).max(1);
        let margin = scale(18);
        let footer = scale(24);
        let width = scale(232);
        let height = ROWS * cell + 2 * pad + 2 * footer;
        let left = monitor.x + margin;
        let right = (monitor.right() - margin - width).max(left);
        let top = monitor.y + margin;
        let bottom = (monitor.bottom() - margin - height).max(top);
        let panel = [(left, top), (right, top), (left, bottom), (right, bottom)]
            .into_iter()
            .map(|(x, y)| Rect {
                x,
                y,
                w: width,
                h: height,
            })
            .max_by_key(|rect| {
                let dx = i64::from(rect.x + rect.w / 2 - p.x);
                let dy = i64::from(rect.y + rect.h / 2 - p.y);
                (
                    !rect.contains(p),
                    -selection.map_or(0, |s| s.overlap(*rect)),
                    dx * dx + dy * dy,
                )
            })
            .expect("four monitor corners");
        win::fill(dc, panel, BACKGROUND);
        win::outline(dc, panel, EDGE);
        let bounds = image.bounds();
        let mut sample = Image {
            width: COLS,
            height: ROWS,
            pixels: Vec::with_capacity((COLS * ROWS) as usize),
        };
        for y in p.y - ROWS / 2..=p.y + ROWS / 2 {
            for x in p.x - COLS / 2..=p.x + COLS / 2 {
                sample
                    .pixels
                    .push(image.pixel(bounds.clamp(Point { x, y })));
            }
        }
        let zoom = Rect {
            x: panel.x + (width - COLS * cell) / 2,
            y: panel.y + pad,
            w: COLS * cell,
            h: ROWS * cell,
        };
        unsafe { SetStretchBltMode(dc, COLORONCOLOR) };
        win::draw_image(dc, &sample, zoom);
        let target = Rect {
            x: zoom.x + COLS / 2 * cell,
            y: zoom.y + ROWS / 2 * cell,
            w: cell,
            h: cell,
        };
        win::outline(
            dc,
            Rect {
                x: target.x - 1,
                y: target.y - 1,
                w: cell + 2,
                h: cell + 2,
            },
            0x101419,
        );
        win::outline(dc, target, 0xFFFFFF);
        let [b, g, r, _] = image.pixel(p).to_le_bytes();
        let color = image.pixel(p) & 0x00FF_FFFF;
        let caption = Rect {
            x: panel.x + pad,
            y: zoom.bottom() + pad / 2,
            w: width - 2 * pad,
            h: footer,
        };
        win::font(dc, scale(13), || {
            win::text(
                dc,
                win::native_rect(caption),
                &format!("X {}     Y {}", global.x, global.y),
                TEXT,
                DT_LEFT,
            );
            let swatch = Rect {
                x: caption.x,
                y: caption.bottom() + scale(5),
                w: scale(13),
                h: scale(13),
            };
            win::fill(dc, swatch, color);
            win::outline(dc, swatch, EDGE);
            let rgb = Rect {
                x: caption.x + scale(21),
                y: caption.bottom(),
                w: caption.w - scale(21),
                ..caption
            };
            win::text(
                dc,
                win::native_rect(rgb),
                &format!("RGB {r}, {g}, {b}"),
                MUTED,
                DT_LEFT,
            );
        });
    }
}

impl AnnotationView {
    pub fn window_bounds(&self) -> Rect {
        let frame = self.session.frame_bounds();
        let toolbar = self.toolbar.outer;
        let x = frame.x.min(toolbar.x);
        let y = frame.y.min(toolbar.y);
        Rect {
            x,
            y,
            w: frame.right().max(toolbar.right()) - x,
            h: frame.bottom().max(toolbar.bottom()) - y,
        }
    }

    pub fn refresh_toolbar(&mut self, screen: Rect, ocr_available: bool) {
        self.toolbar = toolbar_for(self.session.rect(), screen, ocr_available);
    }
}

fn toolbar_for(selection: Rect, screen: Rect, ocr_available: bool) -> Toolbar {
    let corner = Point {
        x: screen.x + selection.right() - 1,
        y: screen.y + selection.bottom() - 1,
    };
    let (mut work, dpi) = win::monitor(corner, true);
    work.x -= screen.x;
    work.y -= screen.y;
    Toolbar::new(selection, work, dpi, ocr_available)
}

impl Toolbar {
    fn paint(&self, dc: HDC, overlay: &Overlay, annotation: &AnnotationView) {
        let Palette {
            panel,
            edge,
            tile,
            hover,
            active,
            ink,
            active_ink,
        } = Palette::new(overlay.appearance.theme);
        win::fill(dc, self.outer, panel);
        win::outline(dc, self.outer, edge);
        let mut hovered_label = None;
        for (index, label) in self.labels().iter().enumerate() {
            let action = button_action(index);
            let rect = self.button(index);
            let selected = action == Action::Tool(overlay.tool);
            let hovered = rect.contains(overlay.pointer);
            if hovered {
                hovered_label = Some(*label);
            }
            let highlighted = selected || annotation.pressed == Some(action);
            let (surface, color) = if highlighted {
                (active, active_ink)
            } else if hovered {
                (hover, ink)
            } else {
                (tile, ink)
            };
            win::fill(dc, rect, surface);
            if highlighted {
                win::outline(dc, rect, active_ink);
            }
            draw_icon(dc, rect, self.scale(18), action, color);
        }

        let style = overlay.styles[overlay.tool.index()];
        let row = self.style_rect(StyleControl::All);
        if let Some(label) = hovered_label {
            win::fill(dc, row, tile);
            win::font(dc, self.scale(13), || {
                win::text(dc, win::native_rect(row), label, ink, DT_CENTER);
            });
            return;
        }
        if overlay.tool == Tool::Mosaic {
            win::font(dc, self.scale(13), || {
                for (control, label) in [
                    (StyleControl::Effect, format!("{}  ▾", style.effect.label())),
                    (
                        StyleControl::EffectSize,
                        format!("{} · {} px  ▾", style.effect.size_label(), style.width),
                    ),
                ] {
                    let rect = self.style_rect(control);
                    win::fill(
                        dc,
                        rect,
                        if rect.contains(overlay.pointer) {
                            hover
                        } else {
                            tile
                        },
                    );
                    win::outline(dc, rect, panel);
                    win::text(dc, win::native_rect(rect), &label, ink, DT_CENTER);
                }
            });
            return;
        }
        let color = self.style_rect(StyleControl::Color);
        let width = self.style_rect(StyleControl::Width);
        let opacity = self.style_rect(StyleControl::Opacity);
        for control in [color, width, opacity] {
            win::fill(
                dc,
                control,
                if control.contains(overlay.pointer) {
                    hover
                } else {
                    tile
                },
            );
            win::outline(dc, control, panel);
        }
        let swatch = Rect {
            x: row.x + self.scale(8),
            y: row.y + (row.h - self.scale(12)) / 2,
            w: self.scale(12),
            h: self.scale(12),
        };
        win::fill(dc, swatch, style.rgb);
        win::outline(dc, swatch, edge);
        let color_label = Rect {
            x: swatch.right() + self.scale(7),
            w: color.w - self.scale(32),
            ..color
        };
        win::font(dc, self.scale(13), || {
            win::text(dc, win::native_rect(color_label), "Style", ink, DT_LEFT);
            win::text(
                dc,
                win::native_rect(width),
                &format!("{} px  ▾", style.width),
                ink,
                DT_CENTER,
            );
            win::text(
                dc,
                win::native_rect(opacity),
                &format!("{}%  ▾", style.opacity),
                ink,
                DT_CENTER,
            );
        });
    }
}

fn draw_icon(dc: HDC, button: Rect, size: i32, action: Action, color: u32) {
    let x = button.x + (button.w - size) / 2;
    let y = button.y + (button.h - size) / 2;
    let point = |(u, v): (i32, i32)| POINT {
        x: x + u * size / 18,
        y: y + v * size / 18,
    };
    let line = |coords: &[(i32, i32)]| {
        let points: Vec<_> = coords.iter().copied().map(point).collect();
        unsafe { Polyline(dc, points.as_ptr(), points.len() as i32) };
    };
    unsafe {
        let pen = CreatePen(PS_SOLID, (size / 9).max(1), win::rgb(color));
        let old_pen = SelectObject(dc, pen);
        match icon(action) {
            Icon::Ellipse => {
                let brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
                let a = point((1, 3));
                let b = point((17, 15));
                Ellipse(dc, a.x, a.y, b.x, b.y);
                SelectObject(dc, brush);
            }
            Icon::Paths(paths) => {
                for path in paths {
                    line(path);
                }
            }
            Icon::Mosaic => {
                for tile in MOSAIC_TILES {
                    let p = point(tile);
                    win::fill(
                        dc,
                        Rect {
                            x: p.x,
                            y: p.y,
                            w: (size * 4 / 18).max(1),
                            h: (size * 4 / 18).max(1),
                        },
                        color,
                    );
                }
            }
        }
        SelectObject(dc, old_pen);
        DeleteObject(pen);
    }
}
