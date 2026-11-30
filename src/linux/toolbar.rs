use sleipnir_capture::image::{Point, Rect, Style, Tool};
use x11rb::protocol::xproto::Drawable;

use crate::capture_ui::{
    Action, BUTTONS, Icon, MOSAIC_TILES, Palette, StyleControl, Toolbar, button_action, icon,
};

use super::display::Display;
use super::{Result, relative};

pub struct Canvas<'a> {
    pub display: &'a Display,
    pub surface: Drawable,
}

impl Canvas<'_> {
    pub fn fill(&self, rect: Rect, color: u32) -> Result<()> {
        self.display.fill(self.surface, rect, color)
    }

    pub fn frame(&self, rect: Rect, color: u32) -> Result<()> {
        self.display.solid_outline(self.surface, rect, color)
    }

    pub fn label(&self, rect: Rect, text: &str, centered: bool, fg: u32, bg: u32) -> Result<()> {
        let pixels = text.chars().count() as i32 * 6;
        if rect.w < pixels || rect.h < 14 {
            return Ok(());
        }
        self.display.text(
            self.surface,
            Point {
                x: rect.x + if centered { (rect.w - pixels) / 2 } else { 0 },
                y: rect.y + (rect.h + 8) / 2,
            },
            text,
            fg,
            bg,
        )
    }

    pub fn line(&self, points: &[Point], width: u32, rgb: u32) -> Result<()> {
        self.display.line(self.surface, points, width, rgb)
    }

    fn icon(&self, button: Rect, action: Action, color: u32) -> Result<()> {
        let size = 18.min(button.w - 4).min(button.h - 4);
        if size <= 0 {
            return Ok(());
        }
        let point = |(x, y)| Point {
            x: button.x + (button.w - size) / 2 + x * size / 18,
            y: button.y + (button.h - size) / 2 + y * size / 18,
        };
        match icon(action) {
            Icon::Ellipse => {
                let a = point((1, 3));
                self.display.ellipse(
                    self.surface,
                    Rect {
                        x: a.x,
                        y: a.y,
                        w: 16 * size / 18,
                        h: 12 * size / 18,
                    },
                    2,
                    color,
                )?;
            }
            Icon::Paths(paths) => {
                for path in paths {
                    let points: Vec<_> = path.iter().copied().map(point).collect();
                    self.line(&points, 2, color)?;
                }
            }
            Icon::Mosaic => {
                for tile in MOSAIC_TILES {
                    let p = point(tile);
                    let w = (4 * size / 18).max(1);
                    self.fill(
                        Rect {
                            x: p.x,
                            y: p.y,
                            w,
                            h: w,
                        },
                        color,
                    )?;
                }
            }
        }
        Ok(())
    }

    fn dropdown(&self, rect: Rect, label: &str, ink: u32, background: u32) -> Result<()> {
        let total = label.chars().count() as i32 * 6 + 12;
        if total > rect.w {
            return self.label(rect, label, true, ink, background);
        }
        let x = rect.x + (rect.w - total) / 2;
        let arrow = x + total - 8;
        let y = rect.y + rect.h / 2 - 2;
        self.label(Rect { x, ..rect }, label, false, ink, background)?;
        self.line(
            &[
                Point { x: arrow, y },
                Point {
                    x: arrow + 3,
                    y: y + 3,
                },
                Point { x: arrow + 6, y },
            ],
            1,
            ink,
        )
    }
}

pub struct ToolbarView {
    pub tool: Tool,
    pub style: Style,
    pub hovered: Option<Action>,
    pub pressed: Option<Action>,
    pub status: Option<&'static str>,
}

impl ToolbarView {
    pub fn paint(
        &self,
        canvas: &Canvas<'_>,
        bar: &Toolbar,
        bounds: Rect,
        palette: &Palette,
    ) -> Result<()> {
        let outer = relative(bar.outer, bounds);
        let Palette {
            panel,
            edge,
            tile,
            hover,
            active,
            ink,
            active_ink,
        } = *palette;
        canvas.fill(outer, panel)?;
        canvas.frame(outer, edge)?;
        let mut hovered_label = None;
        for (index, &label) in BUTTONS.iter().enumerate() {
            let action = button_action(index);
            let rect = relative(bar.button(index), bounds);
            let highlighted = action == Action::Tool(self.tool) || self.pressed == Some(action);
            let hovered = self.hovered == Some(action);
            if hovered {
                hovered_label = Some(label);
            }
            let (surface, color) = if highlighted {
                (active, active_ink)
            } else if hovered {
                (hover, ink)
            } else {
                (tile, ink)
            };
            canvas.fill(rect, surface)?;
            if highlighted {
                canvas.frame(rect, active_ink)?;
            }
            canvas.icon(rect, action, color)?;
        }

        let row = relative(bar.style_rect(StyleControl::All), bounds);
        if let Some(label) = self.status.or(hovered_label) {
            canvas.fill(row, tile)?;
            return canvas.label(row, label, true, ink, tile);
        }
        let surface = |control| {
            if self.hovered == Some(Action::Style(control)) {
                hover
            } else {
                tile
            }
        };
        if self.tool == Tool::Mosaic {
            for (control, label) in [
                (StyleControl::Effect, self.style.effect.label().to_owned()),
                (
                    StyleControl::EffectSize,
                    format!(
                        "{} · {} px",
                        self.style.effect.size_label(),
                        self.style.width
                    ),
                ),
            ] {
                let rect = relative(bar.style_rect(control), bounds);
                let background = surface(control);
                canvas.fill(rect, background)?;
                canvas.frame(rect, panel)?;
                canvas.dropdown(rect, &label, ink, background)?;
            }
            return Ok(());
        }
        for control in [
            StyleControl::Color,
            StyleControl::Width,
            StyleControl::Opacity,
        ] {
            let rect = relative(bar.style_rect(control), bounds);
            let background = surface(control);
            canvas.fill(rect, background)?;
            canvas.frame(rect, panel)?;
            match control {
                StyleControl::Color => {
                    let swatch = Rect {
                        x: rect.x + 8,
                        y: rect.y + (rect.h - 12) / 2,
                        w: 12,
                        h: 12,
                    };
                    canvas.fill(swatch, self.style.rgb)?;
                    canvas.frame(swatch, edge)?;
                    let x = swatch.right() + 7;
                    canvas.label(
                        Rect {
                            x,
                            w: rect.right() - x,
                            ..rect
                        },
                        "Style",
                        false,
                        ink,
                        background,
                    )?;
                }
                StyleControl::Width => {
                    canvas.dropdown(rect, &format!("{} px", self.style.width), ink, background)?
                }
                StyleControl::Opacity => {
                    canvas.dropdown(rect, &format!("{}%", self.style.opacity), ink, background)?
                }
                StyleControl::All | StyleControl::Effect | StyleControl::EffectSize => {
                    unreachable!()
                }
            }
        }
        Ok(())
    }
}
