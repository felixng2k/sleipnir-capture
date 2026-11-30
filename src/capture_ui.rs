use sleipnir_capture::image::{Point, Rect, Tool};
use sleipnir_capture::settings::Theme;

pub const BACKGROUND: u32 = 0x161C24;
pub const ACCENT: u32 = 0x55D6CC;
pub const WIDTHS: [u8; 8] = [1, 2, 3, 4, 6, 8, 12, 16];
pub const MOSAIC_WIDTHS: [u8; 7] = [2, 4, 8, 12, 16, 24, 32];
pub const OPACITIES: [u8; 6] = [10, 25, 50, 75, 90, 100];
pub const BUTTONS: [&str; 9] = [
    "Ellipse  ·  Alt+1",
    "Rectangle  ·  Alt+2",
    "Arrow  ·  Alt+3",
    "Pen  ·  Alt+4",
    "Mosaic  ·  Alt+5",
    "Undo  ·  Ctrl+Z",
    "Save PNG  ·  Ctrl+S",
    "Close  ·  Esc",
    "OCR · Copy text",
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Tool(Tool),
    Undo,
    Save,
    Close,
    Ocr,
    Style(StyleControl),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StyleControl {
    All,
    Color,
    Width,
    Opacity,
    Effect,
    EffectSize,
}

pub fn button_action(index: usize) -> Action {
    match index {
        0..=4 => Action::Tool(Tool::ALL[index]),
        5 => Action::Undo,
        6 => Action::Save,
        8 => Action::Ocr,
        _ => Action::Close,
    }
}

pub struct Toolbar {
    pub outer: Rect,
    dpi: i32,
    button_count: usize,
}

impl Toolbar {
    pub fn new(selection: Rect, work: Rect, dpi: i32, ocr: bool) -> Self {
        let scale = |pixels: i32| pixels * dpi / 96;
        let margin = scale(8);
        let button_count = BUTTONS.len() - usize::from(!ocr);
        let w = scale(button_count as i32 * 34 + 12).min(work.w);
        let h = scale(65).min(work.h);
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
        Self {
            outer: Rect { x, y, w, h },
            dpi,
            button_count,
        }
    }

    pub fn labels(&self) -> &'static [&'static str] {
        &BUTTONS[..self.button_count]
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
            StyleControl::Effect => (0, 50),
            StyleControl::EffectSize => (50, 100),
        };
        let left = row.w * start / 100;
        Rect {
            x: row.x + left,
            w: row.w * end / 100 - left,
            ..row
        }
    }

    pub fn action(&self, point: Point, tool: Tool) -> Option<Action> {
        let controls: &[StyleControl] = if tool == Tool::Mosaic {
            &[StyleControl::Effect, StyleControl::EffectSize]
        } else {
            &[
                StyleControl::Color,
                StyleControl::Width,
                StyleControl::Opacity,
            ]
        };
        for &control in controls {
            if self.style_rect(control).contains(point) {
                return Some(Action::Style(control));
            }
        }
        (0..self.button_count)
            .find_map(|i| self.button(i).contains(point).then(|| button_action(i)))
    }

    pub fn scale(&self, pixels: i32) -> i32 {
        pixels * self.dpi / 96
    }

    pub fn button(&self, index: usize) -> Rect {
        let padding = self.scale(6);
        let width = self.outer.w - 2 * padding;
        let count = self.button_count as i32;
        let left = index as i32 * width / count;
        let right = (index as i32 + 1) * width / count;
        Rect {
            x: self.outer.x + padding + left,
            y: self.outer.y + padding,
            w: right - left - self.scale(2),
            h: self.scale(32),
        }
    }
}

pub struct Palette {
    pub panel: u32,
    pub edge: u32,
    pub tile: u32,
    pub hover: u32,
    pub active: u32,
    pub ink: u32,
    pub active_ink: u32,
}

impl Palette {
    pub fn new(theme: Theme) -> Self {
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
        Self {
            panel,
            edge,
            tile,
            hover,
            active,
            ink,
            active_ink,
        }
    }
}

pub enum Icon {
    Ellipse,
    Paths(&'static [&'static [(i32, i32)]]),
    Mosaic,
}

pub const MOSAIC_TILES: [(i32, i32); 5] = [(2, 2), (11, 2), (6, 6), (2, 11), (11, 11)];

pub fn icon(action: Action) -> Icon {
    match action {
        Action::Tool(Tool::Ellipse) => Icon::Ellipse,
        Action::Tool(Tool::Rectangle) => {
            Icon::Paths(&[&[(2, 3), (16, 3), (16, 15), (2, 15), (2, 3)]])
        }
        Action::Tool(Tool::Arrow) => {
            Icon::Paths(&[&[(2, 15), (15, 3)], &[(8, 3), (15, 3), (15, 10)]])
        }
        Action::Tool(Tool::Pen) => Icon::Paths(&[
            &[(2, 16), (7, 15), (16, 6), (12, 2), (3, 11), (2, 16)],
            &[(10, 4), (14, 8)],
        ]),
        Action::Tool(Tool::Mosaic) => Icon::Mosaic,
        Action::Undo => Icon::Paths(&[
            &[(7, 3), (2, 8), (7, 12)],
            &[(2, 8), (12, 8), (15, 10), (16, 13), (15, 16)],
        ]),
        Action::Save => Icon::Paths(&[
            &[(9, 1), (9, 12)],
            &[(5, 8), (9, 12), (13, 8)],
            &[(2, 12), (2, 16), (16, 16), (16, 12)],
        ]),
        Action::Close => Icon::Paths(&[&[(3, 3), (15, 15)], &[(3, 15), (15, 3)]]),
        Action::Ocr => Icon::Paths(&[
            &[(6, 2), (2, 2), (2, 6)],
            &[(12, 2), (16, 2), (16, 6)],
            &[(2, 12), (2, 16), (6, 16)],
            &[(16, 12), (16, 16), (12, 16)],
            &[(6, 7), (12, 7)],
            &[(6, 11), (12, 11)],
        ]),
        Action::Style(_) => Icon::Paths(&[]),
    }
}
