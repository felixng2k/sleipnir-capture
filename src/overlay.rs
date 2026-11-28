use std::cell::RefCell;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::Graphics::Gdi::*;

use crate::image::{Image, Point, Rect, Stroke, Style, Tool};
use crate::settings::{Appearance, Theme};
use crate::win;

const BACKGROUND: u32 = 0x161C24;
const EDGE: u32 = 0x414E60;
const TEXT: u32 = 0xEDF4FF;
const MUTED: u32 = 0xAABBD0;
const ACCENT: u32 = 0x55D6CC;
const BUTTONS: [&str; 8] = [
    "Ellipse  ·  Alt+1",
    "Rectangle  ·  Alt+2",
    "Arrow  ·  Alt+3",
    "Pen  ·  Alt+4",
    "Mosaic  ·  Alt+5",
    "Undo  ·  Ctrl+Z",
    "Save PNG  ·  Ctrl+S",
    "Close  ·  Esc",
];

pub struct Overlay {
    pub screen: Rect,
    pub frozen: Image,
    pub pointer: Point,
    pub tool: Tool,
    pub styles: [Style; Tool::ALL.len()],
    pub phase: Phase,
    appearance: Appearance,
}

pub enum Phase {
    Select {
        dimmed: Image,
        anchor: Option<Point>,
        buffer: RefCell<Option<win::PaintBuffer>>,
    },
    Annotate(Annotation),
}

pub struct Annotation {
    pub rect: Rect,
    outline_px: i32,
    pub current: Image,
    strokes: Vec<Stroke>,
    live: Option<Stroke>,
    reframe: Option<Reframe>,
    pub toolbar: Toolbar,
    pub pressed: Option<Action>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Tool(Tool),
    Undo,
    Save,
    Close,
    Style(StyleControl),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StyleControl {
    All,
    Color,
    Width,
    Opacity,
}

impl Overlay {
    pub fn new(
        screen: Rect,
        original: Image,
        tool: Tool,
        styles: [Style; Tool::ALL.len()],
        appearance: Appearance,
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
        let rect = Rect::between(anchor, self.frozen.bounds().clamp(self.pointer));
        if rect.w == 1 && rect.h == 1 {
            return false;
        }
        let toolbar = Toolbar::new(rect, self.screen);
        self.phase = Phase::Annotate(Annotation {
            rect,
            outline_px: self.appearance.outline_px,
            current: self.frozen.crop(rect),
            strokes: Vec::new(),
            live: None,
            reframe: None,
            toolbar,
            pressed: None,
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
                            expanded(rect, width),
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
                if win::visible(dc, annotation.rect) {
                    if let Some(stroke) = &annotation.live {
                        let mut preview = annotation.current.clone();
                        stroke.render(&mut preview);
                        win::draw_image(dc, &preview, annotation.rect);
                    } else {
                        win::draw_image(dc, &annotation.current, annotation.rect);
                    }
                }
                win::dashed_border(
                    dc,
                    annotation.frame_bounds(),
                    annotation.outline_px,
                    BACKGROUND,
                    ACCENT,
                );
                for handle in annotation.handles() {
                    for bar in handle.bars.into_iter().flatten() {
                        win::fill(dc, bar, ACCENT);
                        win::outline(dc, bar, BACKGROUND);
                    }
                }
                if win::visible(dc, annotation.toolbar.outer) {
                    let draw = |surface| annotation.toolbar.paint(surface, self, annotation);
                    if let Some(buffer) = win::PaintBuffer::new(dc, annotation.toolbar.outer) {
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

impl Annotation {
    pub fn frame_bounds(&self) -> Rect {
        expanded(self.rect, self.outline_px)
    }

    pub fn window_bounds(&self) -> Rect {
        let frame = self.frame_bounds();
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

    pub fn start_stroke(&mut self, point: Point, tool: Tool, style: Style) {
        let start = self.local(point);
        self.live = Some(Stroke {
            tool,
            style,
            start,
            end: start,
            points: Vec::new(),
        });
    }

    pub fn update_stroke(&mut self, point: Point) {
        let point = self.local(point);
        if let Some(stroke) = &mut self.live {
            stroke.update(point);
        }
    }

    pub fn commit(&mut self, point: Point) -> Option<(Tool, Style)> {
        self.update_stroke(point);
        let stroke = self.live.take()?;
        let used = (stroke.tool, stroke.style);
        stroke.render(&mut self.current);
        self.strokes.push(stroke);
        Some(used)
    }

    pub fn cancel_gesture(&mut self) {
        self.live = None;
        self.pressed = None;
    }

    pub fn is_drawing(&self) -> bool {
        self.live.is_some() || self.reframe.is_some()
    }

    pub fn has_live_stroke(&self) -> bool {
        self.live.is_some()
    }

    pub fn undo(&mut self, frozen: &Image) -> bool {
        if self.strokes.pop().is_none() {
            return false;
        }
        self.rebuild(frozen);
        true
    }

    fn rebuild(&mut self, frozen: &Image) {
        self.current = frozen.crop(self.rect);
        for stroke in &self.strokes {
            stroke.render(&mut self.current);
        }
    }

    pub fn frame_action(&self, point: Point) -> Option<FrameAction> {
        self.reframe
            .map(|drag| drag.action)
            .or_else(|| {
                self.handles()
                    .into_iter()
                    .find(|handle| handle.bars.iter().flatten().any(|bar| bar.contains(point)))
                    .map(|handle| handle.action)
            })
            .or_else(|| {
                (self.frame_bounds().contains(point) && !self.rect.contains(point))
                    .then_some(FrameAction::Move)
            })
    }

    pub fn start_reframe(&mut self, point: Point) -> bool {
        let Some(action) = self.frame_action(point) else {
            return false;
        };
        self.reframe = Some(Reframe {
            action,
            point,
            rect: self.rect,
        });
        true
    }

    pub fn preview_reframe(&mut self, point: Point, frozen: &Image, screen: Rect) -> bool {
        let Some(drag) = self.reframe else {
            return false;
        };
        self.reframe_to(drag.target(point, frozen.bounds()), frozen, screen)
    }

    pub fn finish_reframe(&mut self, point: Point, frozen: &Image, screen: Rect) -> (bool, bool) {
        let Some(drag) = self.reframe.take() else {
            return (false, false);
        };
        let target = drag.target(point, frozen.bounds());
        (target != drag.rect, self.reframe_to(target, frozen, screen))
    }

    pub fn cancel_reframe(&mut self, frozen: &Image, screen: Rect) -> bool {
        self.reframe
            .take()
            .is_some_and(|drag| self.reframe_to(drag.rect, frozen, screen))
    }

    fn reframe_to(&mut self, rect: Rect, frozen: &Image, screen: Rect) -> bool {
        if rect == self.rect {
            return false;
        }
        for stroke in &mut self.strokes {
            stroke.translate(self.rect.x - rect.x, self.rect.y - rect.y);
        }
        self.rect = rect;
        self.toolbar = Toolbar::new(rect, screen);
        self.rebuild(frozen);
        true
    }

    fn handles(&self) -> [Handle; 8] {
        let crop = self.rect;
        let frame = self.frame_bounds();
        let thickness = self.outline_px + 4;
        let length = 15;
        [
            (-1, -1),
            (0, -1),
            (1, -1),
            (-1, 1),
            (0, 1),
            (1, 1),
            (-1, 0),
            (1, 0),
        ]
        .map(|(x, y)| {
            let w = length.min(frame.w / 3).max(1);
            let h = length.min(frame.h / 3).max(1);
            let tw = thickness.min(frame.w / 2);
            let th = thickness.min(frame.h / 2);
            let horizontal = (y != 0).then(|| Rect {
                x: match x {
                    -1 => frame.x,
                    0 => crop.x + (crop.w - w) / 2,
                    _ => frame.right() - w,
                },
                y: if y < 0 { frame.y } else { frame.bottom() - th },
                w,
                h: th,
            });
            let vertical = (x != 0).then(|| Rect {
                x: if x < 0 { frame.x } else { frame.right() - tw },
                y: match y {
                    -1 => frame.y,
                    0 => crop.y + (crop.h - h) / 2,
                    _ => frame.bottom() - h,
                },
                w: tw,
                h,
            });
            Handle {
                action: FrameAction::Resize(x, y),
                bars: [horizontal, vertical],
            }
        })
    }

    fn local(&self, point: Point) -> Point {
        // Keep coordinates outside the crop while a captured drag is in progress.
        // Raster clipping prevents drawing outside the image or along a clamped edge.
        Point {
            x: point.x - self.rect.x,
            y: point.y - self.rect.y,
        }
    }
}

#[derive(Clone, Copy)]
pub enum FrameAction {
    Move,
    Resize(i32, i32),
}

struct Handle {
    action: FrameAction,
    bars: [Option<Rect>; 2],
}

#[derive(Clone, Copy)]
struct Reframe {
    action: FrameAction,
    point: Point,
    rect: Rect,
}

impl Reframe {
    fn target(self, point: Point, screen: Rect) -> Rect {
        let dx = point.x - self.point.x;
        let dy = point.y - self.point.y;
        let rect = self.rect;
        match self.action {
            FrameAction::Move => Rect {
                x: (rect.x + dx).clamp(screen.x, screen.right() - rect.w),
                y: (rect.y + dy).clamp(screen.y, screen.bottom() - rect.h),
                ..rect
            },
            FrameAction::Resize(x, y) => {
                let left = if x < 0 {
                    (rect.x + dx).clamp(screen.x, rect.right() - 1)
                } else {
                    rect.x
                };
                let top = if y < 0 {
                    (rect.y + dy).clamp(screen.y, rect.bottom() - 1)
                } else {
                    rect.y
                };
                let right = if x > 0 {
                    (rect.right() + dx).clamp(left + 1, screen.right())
                } else {
                    rect.right()
                };
                let bottom = if y > 0 {
                    (rect.bottom() + dy).clamp(top + 1, screen.bottom())
                } else {
                    rect.bottom()
                };
                Rect {
                    x: left,
                    y: top,
                    w: right - left,
                    h: bottom - top,
                }
            }
        }
    }
}

pub struct Toolbar {
    pub outer: Rect,
    dpi: i32,
}

fn expanded(rect: Rect, width: i32) -> Rect {
    Rect {
        x: rect.x - width,
        y: rect.y - width,
        w: rect.w + 2 * width,
        h: rect.h + 2 * width,
    }
}

impl Toolbar {
    fn new(selection: Rect, screen: Rect) -> Self {
        let corner = Point {
            x: screen.x + selection.right() - 1,
            y: screen.y + selection.bottom() - 1,
        };
        let (mut work, dpi) = win::monitor(corner, true);
        work.x -= screen.x;
        work.y -= screen.y;
        let mut toolbar = Self {
            outer: Rect::default(),
            dpi,
        };
        let margin = toolbar.scale(8);
        let wanted = toolbar.scale(BUTTONS.len() as i32 * 34 + 12);
        let w = wanted.min(work.w);
        let h = toolbar.scale(65).min(work.h);
        let x = (selection.right() - w).clamp(work.x, work.right() - w);
        let below = selection.bottom() + margin;
        let above = selection.y - margin - h;
        let y = if below + h <= work.bottom() {
            below
        } else if above >= work.y {
            above
        } else {
            selection.bottom() - h - margin
        }
        .clamp(work.y, work.bottom() - h);
        toolbar.outer = Rect { x, y, w, h };
        toolbar
    }

    pub fn style_rect(&self, control: StyleControl) -> Rect {
        let gap = self.scale(6);
        let y = self.outer.y + self.scale(39);
        let row = Rect {
            x: self.outer.x + gap,
            y,
            w: self.outer.w - 2 * gap,
            h: self.outer.bottom() - gap - y,
        };
        let (start, end) = match control {
            StyleControl::All => (0, 100),
            StyleControl::Color => (0, 44),
            StyleControl::Width => (44, 71),
            StyleControl::Opacity => (71, 100),
        };
        let left = row.w * start / 100;
        Rect {
            x: row.x + left,
            w: row.w * end / 100 - left,
            ..row
        }
    }

    pub fn action(&self, point: Point, tool: Tool) -> Option<Action> {
        if tool == Tool::Mosaic && self.style_rect(StyleControl::All).contains(point) {
            return Some(Action::Style(StyleControl::Width));
        }
        for control in [
            StyleControl::Color,
            StyleControl::Width,
            StyleControl::Opacity,
        ] {
            if self.style_rect(control).contains(point) {
                return Some(Action::Style(control));
            }
        }
        BUTTONS
            .iter()
            .enumerate()
            .find_map(|(i, _)| self.button(i).contains(point).then(|| button_action(i)))
    }

    fn scale(&self, pixels: i32) -> i32 {
        pixels * self.dpi / 96
    }

    fn button(&self, index: usize) -> Rect {
        let padding = self.scale(6);
        let actual_width = self.outer.w - 2 * padding;
        let count = BUTTONS.len() as i32;
        let left = index as i32 * actual_width / count;
        let right = (index as i32 + 1) * actual_width / count;
        Rect {
            x: self.outer.x + padding + left,
            y: self.outer.y + padding,
            w: right - left - self.scale(2),
            h: self.scale(32),
        }
    }

    fn paint(&self, dc: HDC, overlay: &Overlay, annotation: &Annotation) {
        let theme = overlay.appearance.theme;
        let (panel, edge, tile, hover, active, ink, active_ink) = match theme {
            Theme::Dark => (
                0x161C24, 0x8998AC, 0x262F3A, 0x3D4D61, 0x24555B, 0xEDF4FF, 0x93F6EC,
            ),
            Theme::Light => (
                0xF5F7FA, 0x627185, 0xE0E7EF, 0xCDD9E8, 0xB8E8E3, 0x172536, 0x08454D,
            ),
            Theme::Grey => (
                0xCDD1D5, 0x515A63, 0xE4E7EA, 0xF5F6F7, 0x526370, 0x232B33, 0xFFFFFF,
            ),
        };
        win::fill(dc, self.outer, panel);
        win::outline(dc, self.outer, edge);
        let mut hovered_label = None;
        for (index, label) in BUTTONS.iter().enumerate() {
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
            win::fill(
                dc,
                row,
                if row.contains(overlay.pointer) {
                    hover
                } else {
                    tile
                },
            );
            win::font(dc, self.scale(13), || {
                win::text(
                    dc,
                    win::native_rect(row),
                    &format!("Block size  ·  {} px  ▾", style.width),
                    ink,
                    DT_CENTER,
                );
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
        match action {
            Action::Tool(Tool::Ellipse) => {
                let brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
                let a = point((1, 3));
                let b = point((17, 15));
                Ellipse(dc, a.x, a.y, b.x, b.y);
                SelectObject(dc, brush);
            }
            Action::Tool(Tool::Rectangle) => line(&[(2, 3), (16, 3), (16, 15), (2, 15), (2, 3)]),
            Action::Tool(Tool::Arrow) => {
                line(&[(2, 15), (15, 3)]);
                line(&[(8, 3), (15, 3), (15, 10)]);
            }
            Action::Tool(Tool::Pen) => {
                line(&[(2, 16), (7, 15), (16, 6), (12, 2), (3, 11), (2, 16)]);
                line(&[(10, 4), (14, 8)]);
            }
            Action::Tool(Tool::Mosaic) => {
                for (left, top) in [(2, 2), (11, 2), (6, 6), (2, 11), (11, 11)] {
                    let p = point((left, top));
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
            Action::Undo => {
                line(&[(7, 3), (2, 8), (7, 12)]);
                line(&[(2, 8), (12, 8), (15, 10), (16, 13), (15, 16)]);
            }
            Action::Save => {
                line(&[(9, 1), (9, 12)]);
                line(&[(5, 8), (9, 12), (13, 8)]);
                line(&[(2, 12), (2, 16), (16, 16), (16, 12)]);
            }
            Action::Close => {
                line(&[(3, 3), (15, 15)]);
                line(&[(3, 15), (15, 3)]);
            }
            Action::Style(_) => {}
        }
        SelectObject(dc, old_pen);
        DeleteObject(pen);
    }
}

fn button_action(index: usize) -> Action {
    match index {
        0..=4 => Action::Tool(Tool::ALL[index]),
        5 => Action::Undo,
        6 => Action::Save,
        _ => Action::Close,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_preserves_size_and_stays_on_the_frozen_desktop() {
        let rect = Rect {
            x: 20,
            y: 25,
            w: 60,
            h: 50,
        };
        let drag = Reframe {
            action: FrameAction::Move,
            point: Point { x: 35, y: 24 },
            rect,
        };
        let desktop = Rect {
            x: 0,
            y: 0,
            w: 160,
            h: 100,
        };
        assert_eq!(
            drag.target(Point { x: 300, y: -50 }, desktop),
            Rect {
                x: 100,
                y: 0,
                ..rect
            }
        );
    }

    #[test]
    fn edge_resize_changes_one_axis_and_corners_cannot_invert() {
        let rect = Rect {
            x: 20,
            y: 25,
            w: 60,
            h: 50,
        };
        let desktop = Rect {
            x: 0,
            y: 0,
            w: 160,
            h: 100,
        };
        let edge = Reframe {
            action: FrameAction::Resize(1, 0),
            point: Point { x: 80, y: 50 },
            rect,
        };
        assert_eq!(
            edge.target(Point { x: 107, y: 0 }, desktop),
            Rect { w: 87, ..rect }
        );
        let corner = Reframe {
            action: FrameAction::Resize(-1, -1),
            point: Point { x: 20, y: 25 },
            rect,
        };
        assert_eq!(
            corner.target(Point { x: 200, y: 200 }, desktop),
            Rect {
                x: 79,
                y: 74,
                w: 1,
                h: 1
            }
        );
    }
}
