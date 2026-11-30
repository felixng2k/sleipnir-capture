use sleipnir_capture::image::{MosaicEffect, Point, Rect, Style, Tool};
use x11rb::CURRENT_TIME;
use x11rb::protocol::xproto::{ConnectionExt as _, Window};

use crate::capture_ui::{MOSAIC_WIDTHS, OPACITIES, Palette, StyleControl, WIDTHS};

use super::Result;
use super::display::{Display, Surface};
use super::keys::ESCAPE;
use super::toolbar::Canvas;

const ROW: i32 = 23;
pub const MAX_MENU_WIDTH: i32 = 222;
pub const MAX_MENU_HEIGHT: i32 = 210;
const PAD: i32 = 4;
const SWATCH: i32 = 25;
const COLORS_ACROSS: usize = 8;
const COLORS: [u32; 40] = [
    0x000000, 0x333333, 0x666666, 0x999999, 0xBBBBBB, 0xDDDDDD, 0xEEEEEE, 0xFFFFFF, 0xC00000,
    0xF5233E, 0xFF6B20, 0xFFCB00, 0x96D000, 0x00A650, 0x00A9B7, 0x0076E3, 0x5C31B0, 0xAB3097,
    0xED588C, 0xB65C24, 0x846000, 0x607C16, 0x067646, 0x163E83, 0xEFADAD, 0xFFC0CB, 0xFFC99C,
    0xFFE78A, 0xD9EB9E, 0xA9E1BA, 0xA9DEEB, 0xACCDFF, 0xD8C1F3, 0xF0B6E5, 0xFF93B2, 0x5E4435,
    0x7A7241, 0x214E47, 0x293746, 0x242633,
];

pub enum Choice {
    Close,
    Open(StyleControl),
    Set(Style),
    Stay,
}

pub struct Menu {
    pub tool: Tool,
    pub control: StyleControl,
    style: Style,
    selection: Option<usize>,
    hex: String,
    replace_hex: bool,
}

impl Menu {
    pub fn new(tool: Tool, control: StyleControl, style: Style) -> Self {
        Self {
            tool,
            control,
            style,
            selection: None,
            hex: format!("{:06X}", style.rgb),
            replace_hex: true,
        }
    }

    fn values(&self) -> &[u8] {
        match self.control {
            StyleControl::EffectSize => &MOSAIC_WIDTHS,
            StyleControl::Width => &WIDTHS,
            StyleControl::Opacity => &OPACITIES,
            _ => &[],
        }
    }

    fn rows(&self) -> usize {
        match self.control {
            StyleControl::All => 3,
            StyleControl::Effect => MosaicEffect::ALL.len(),
            _ => self.values().len(),
        }
    }

    fn bounds(&self, anchor: Rect, screen: Rect) -> Rect {
        let (w, h) = if self.control == StyleControl::Color {
            (MAX_MENU_WIDTH, MAX_MENU_HEIGHT)
        } else {
            (150, self.rows() as i32 * ROW + 2 * PAD)
        };
        let w = w.min(screen.w);
        let h = h.min(screen.h);
        let y = anchor.y - h;
        Rect {
            x: anchor.x.clamp(screen.x, screen.right() - w),
            y: y.clamp(screen.y, screen.bottom() - h),
            w,
            h,
        }
    }

    fn index_at(&self, point: Point, bounds: Rect) -> Option<usize> {
        if self.control == StyleControl::Color {
            return (0..COLORS.len()).find(|&index| swatch(index).contains(point));
        }
        let index = point.y.checked_sub(PAD)? / ROW;
        (Rect {
            x: PAD,
            y: PAD,
            w: bounds.w - 2 * PAD,
            h: self.rows() as i32 * ROW,
        }
        .contains(point))
        .then_some(index as usize)
    }

    pub fn hover(&mut self, point: Point, bounds: Rect) -> bool {
        let next = self.index_at(point, bounds);
        std::mem::replace(&mut self.selection, next) != next
    }

    pub fn click(&mut self, point: Point, bounds: Rect) -> Choice {
        if !bounds.contains(point) {
            return Choice::Close;
        }
        if let Some(index) = self.index_at(point, bounds) {
            return self.choose(index);
        }
        if self.control == StyleControl::Color {
            if APPLY.contains(point) {
                return self.apply_color();
            }
            if CANCEL.contains(point) {
                return Choice::Close;
            }
            if HEX_INPUT.contains(point) {
                self.replace_hex = true;
            }
        }
        Choice::Stay
    }

    pub fn key(&mut self, symbol: u32, control: bool) -> Choice {
        const ENTER: u32 = 0xff0d;
        const HOME: u32 = 0xff50;
        const END: u32 = 0xff57;
        const LEFT: u32 = 0xff51;
        const UP: u32 = 0xff52;
        const RIGHT: u32 = 0xff53;
        const DOWN: u32 = 0xff54;
        if symbol == ESCAPE {
            return Choice::Close;
        }
        if self.control == StyleControl::Color {
            match symbol {
                ENTER | 0xff8d => {
                    return self
                        .selection
                        .map_or_else(|| self.apply_color(), |index| self.choose(index));
                }
                0x61 if control => self.replace_hex = true,
                0xff08 | 0xffff => {
                    self.selection = None;
                    if std::mem::take(&mut self.replace_hex) || symbol == 0xffff {
                        self.hex.clear();
                    } else {
                        self.hex.pop();
                    }
                }
                LEFT | UP | RIGHT | DOWN => {
                    let current = self.selection.unwrap_or(0);
                    let next = match symbol {
                        LEFT => current.saturating_sub(1),
                        UP => current.saturating_sub(COLORS_ACROSS),
                        RIGHT => current + 1,
                        _ => current + COLORS_ACROSS,
                    };
                    self.selection = Some(if self.selection.is_none() {
                        0
                    } else {
                        next.min(COLORS.len() - 1)
                    });
                }
                _ if !control => {
                    if let Some(digit) = char::from_u32(symbol).filter(char::is_ascii_hexdigit) {
                        self.selection = None;
                        if std::mem::take(&mut self.replace_hex) {
                            self.hex.clear();
                        }
                        if self.hex.len() < 6 {
                            self.hex.push(digit.to_ascii_uppercase());
                        }
                    }
                }
                _ => {}
            }
        } else {
            let last = self.rows() - 1;
            match symbol {
                ENTER | 0xff8d | RIGHT => {
                    return self
                        .selection
                        .map_or(Choice::Stay, |index| self.choose(index));
                }
                UP => {
                    self.selection = Some(
                        self.selection
                            .map_or(last, |index| index.checked_sub(1).unwrap_or(last)),
                    )
                }
                DOWN => {
                    self.selection =
                        Some(self.selection.map_or(0, |index| (index + 1) % self.rows()))
                }
                HOME => self.selection = Some(0),
                END => self.selection = Some(last),
                _ => {}
            }
        }
        Choice::Stay
    }

    fn choose(&self, index: usize) -> Choice {
        let mut style = self.style;
        match self.control {
            StyleControl::All => {
                return Choice::Open(
                    [
                        StyleControl::Color,
                        StyleControl::Width,
                        StyleControl::Opacity,
                    ][index],
                );
            }
            StyleControl::Color => style.rgb = COLORS[index],
            StyleControl::Width | StyleControl::EffectSize => style.width = self.values()[index],
            StyleControl::Effect => style.effect = MosaicEffect::ALL[index],
            StyleControl::Opacity => style.opacity = self.values()[index],
        }
        Choice::Set(style)
    }

    fn color_input(&self) -> Option<u32> {
        (self.hex.len() == 6)
            .then(|| u32::from_str_radix(&self.hex, 16).ok())
            .flatten()
    }

    fn apply_color(&self) -> Choice {
        self.color_input()
            .map_or(Choice::Stay, |rgb| Choice::Set(Style { rgb, ..self.style }))
    }

    fn paint(&self, canvas: &Canvas<'_>, bounds: Rect, palette: &Palette) -> Result<()> {
        canvas.fill(bounds, palette.panel)?;
        canvas.frame(bounds, palette.edge)?;
        if self.control == StyleControl::Color {
            return self.paint_colors(canvas, palette);
        }
        for index in 0..self.rows() {
            let rect = Rect {
                x: PAD,
                y: PAD + index as i32 * ROW,
                w: bounds.w - 2 * PAD,
                h: ROW,
            };
            let bg = if self.selection == Some(index) {
                palette.hover
            } else {
                palette.panel
            };
            canvas.fill(rect, bg)?;
            let label = match self.control {
                StyleControl::All => ["Color...", "Width", "Opacity"][index].to_owned(),
                StyleControl::Width | StyleControl::EffectSize => {
                    format!("{} px", self.values()[index])
                }
                StyleControl::Effect => MosaicEffect::ALL[index].label().to_owned(),
                StyleControl::Opacity => format!("{}%", self.values()[index]),
                StyleControl::Color => unreachable!(),
            };
            canvas.label(
                Rect {
                    x: rect.x + 24,
                    w: rect.w - 34,
                    ..rect
                },
                &label,
                false,
                palette.ink,
                bg,
            )?;
            let checked = match self.control {
                StyleControl::Width | StyleControl::EffectSize => {
                    self.values()[index] == self.style.width
                }
                StyleControl::Effect => MosaicEffect::ALL[index] == self.style.effect,
                StyleControl::Opacity => self.values()[index] == self.style.opacity,
                _ => false,
            };
            let y = rect.y + rect.h / 2;
            if checked {
                let x = rect.x + 8;
                canvas.line(
                    &[
                        Point { x, y },
                        Point { x: x + 3, y: y + 3 },
                        Point { x: x + 9, y: y - 4 },
                    ],
                    1,
                    palette.ink,
                )?;
            } else if self.control == StyleControl::All && index != 0 {
                let x = rect.right() - 13;
                canvas.line(
                    &[
                        Point { x, y: y - 4 },
                        Point { x: x + 4, y },
                        Point { x, y: y + 4 },
                    ],
                    1,
                    palette.ink,
                )?;
            }
        }
        Ok(())
    }

    fn paint_colors(&self, canvas: &Canvas<'_>, palette: &Palette) -> Result<()> {
        canvas.label(
            Rect {
                x: 11,
                y: 5,
                w: 199,
                h: 21,
            },
            "Color palette",
            false,
            palette.ink,
            palette.panel,
        )?;
        for (index, &color) in COLORS.iter().enumerate() {
            let rect = swatch(index);
            let outline = if self.selection == Some(index) || color == self.style.rgb {
                palette.active_ink
            } else {
                palette.edge
            };
            canvas.fill(rect, color)?;
            canvas.frame(rect, outline)?;
            if self.selection == Some(index) {
                canvas.frame(rect.expanded(-1), outline)?;
            }
        }
        canvas.label(
            Rect {
                x: 11,
                y: HEX_INPUT.y,
                w: 70,
                h: HEX_INPUT.h,
            },
            "Hex RGB",
            false,
            palette.ink,
            palette.panel,
        )?;
        canvas.fill(HEX_INPUT, palette.tile)?;
        canvas.frame(HEX_INPUT, palette.edge)?;
        canvas.label(
            HEX_INPUT,
            &format!("#{}", self.hex),
            true,
            palette.ink,
            palette.tile,
        )?;
        let preview = Rect {
            x: 160,
            y: HEX_INPUT.y,
            w: 50,
            h: HEX_INPUT.h,
        };
        canvas.fill(preview, self.color_input().unwrap_or(self.style.rgb))?;
        canvas.frame(preview, palette.edge)?;
        for (rect, label) in [(APPLY, "Apply"), (CANCEL, "Cancel")] {
            canvas.fill(rect, palette.tile)?;
            canvas.frame(rect, palette.edge)?;
            canvas.label(rect, label, true, palette.ink, palette.tile)?;
        }
        Ok(())
    }
}

const HEX_INPUT: Rect = Rect {
    x: 79,
    y: 154,
    w: 75,
    h: 21,
};
const APPLY: Rect = Rect {
    x: 79,
    y: 181,
    w: 63,
    h: 21,
};
const CANCEL: Rect = Rect {
    x: 147,
    y: 181,
    w: 63,
    h: 21,
};

fn swatch(index: usize) -> Rect {
    Rect {
        x: 11 + (index % COLORS_ACROSS) as i32 * SWATCH,
        y: 26 + (index / COLORS_ACROSS) as i32 * SWATCH,
        w: SWATCH - 3,
        h: SWATCH - 3,
    }
}

pub struct Popup {
    pub menu: Menu,
    pub bounds: Rect,
    buffer: Surface,
}

impl Popup {
    pub fn open(
        display: &Display,
        editor: Window,
        menu: Menu,
        anchor: Rect,
        screen: Rect,
    ) -> Result<Self> {
        let bounds = menu.bounds(anchor, screen);
        let buffer = display.pixmap(bounds.w, bounds.h)?;
        display.grab_pointer(editor)?;
        Ok(Self {
            menu,
            bounds,
            buffer,
        })
    }

    fn local(&self, point: Point) -> Point {
        Point {
            x: point.x - self.bounds.x,
            y: point.y - self.bounds.y,
        }
    }

    fn client(&self) -> Rect {
        Rect {
            x: 0,
            y: 0,
            ..self.bounds
        }
    }

    pub fn hover(&mut self, point: Point) -> bool {
        self.menu.hover(self.local(point), self.client())
    }

    pub fn click(&mut self, point: Point) -> Choice {
        self.menu.click(self.local(point), self.client())
    }

    fn paint_buffer(&self, display: &Display, palette: &Palette) -> Result<()> {
        self.menu.paint(
            &Canvas {
                display,
                surface: self.buffer.id,
            },
            self.client(),
            palette,
        )
    }

    pub fn paint(
        &self,
        display: &Display,
        palette: &Palette,
        target: u32,
        at: Point,
    ) -> Result<()> {
        self.paint_buffer(display, palette)?;
        display.copy(self.buffer.id, target, self.client(), at)
    }

    pub fn close(self, display: &Display) -> Result<()> {
        display.conn.ungrab_pointer(CURRENT_TIME)?.check()?;
        Ok(())
    }
}
