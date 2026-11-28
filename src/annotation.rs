use crate::image::{Image, Point, Rect, Stroke, Style, Tool};

/// The editable crop and annotation history for a single frozen screenshot.
pub struct Annotation {
    rect: Rect,
    outline_px: i32,
    current: Image,
    strokes: Vec<Stroke>,
    live: Option<Stroke>,
    reframe: Option<Reframe>,
}

impl Annotation {
    pub fn from_selection(
        frozen: &Image,
        start: Point,
        end: Point,
        outline_px: i32,
    ) -> Option<Self> {
        let bounds = frozen.bounds();
        let rect = Rect::between(bounds.clamp(start), bounds.clamp(end));
        if rect.w == 1 && rect.h == 1 {
            return None;
        }
        Some(Self {
            rect,
            outline_px,
            current: frozen.crop(rect),
            strokes: Vec::new(),
            live: None,
            reframe: None,
        })
    }

    pub fn rect(&self) -> Rect {
        self.rect
    }

    pub fn image(&self) -> &Image {
        &self.current
    }

    pub fn preview(&self) -> Option<Image> {
        let stroke = self.live.as_ref()?;
        let mut image = self.current.clone();
        stroke.render(&mut image);
        Some(image)
    }

    pub fn handle_bars(&self) -> impl Iterator<Item = Rect> {
        self.handles()
            .into_iter()
            .flat_map(|handle| handle.bars.into_iter().flatten())
    }

    pub fn frame_bounds(&self) -> Rect {
        self.rect.expanded(self.outline_px)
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

    pub fn cancel_stroke(&mut self) {
        self.live = None;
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

    pub fn preview_reframe(&mut self, point: Point, frozen: &Image) -> bool {
        let Some(drag) = self.reframe else {
            return false;
        };
        self.reframe_to(drag.target(point, frozen.bounds()), frozen)
    }

    pub fn finish_reframe(&mut self, point: Point, frozen: &Image) -> (bool, bool) {
        let Some(drag) = self.reframe.take() else {
            return (false, false);
        };
        let target = drag.target(point, frozen.bounds());
        (target != drag.rect, self.reframe_to(target, frozen))
    }

    pub fn cancel_reframe(&mut self, frozen: &Image) -> bool {
        self.reframe
            .take()
            .is_some_and(|drag| self.reframe_to(drag.rect, frozen))
    }

    fn reframe_to(&mut self, rect: Rect, frozen: &Image) -> bool {
        if rect == self.rect {
            return false;
        }
        for stroke in &mut self.strokes {
            stroke.translate(self.rect.x - rect.x, self.rect.y - rect.y);
        }
        self.rect = rect;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reframing_and_undo_preserve_frozen_desktop_coordinates() {
        let frozen = Image {
            width: 160,
            height: 100,
            pixels: vec![0; 160 * 100],
        };
        let mut session =
            Annotation::from_selection(&frozen, Point { x: 12, y: 12 }, Point { x: 92, y: 62 }, 3)
                .unwrap();
        let dot = Point { x: 50, y: 40 };
        session.start_stroke(dot, Tool::Pen, Style::default());
        assert_ne!(session.preview().unwrap().pixel(Point { x: 38, y: 28 }), 0);
        assert_eq!(session.image().pixel(Point { x: 38, y: 28 }), 0);
        session.commit(dot).unwrap();
        assert!(session.start_reframe(Point { x: 38, y: 10 }));
        assert_eq!(
            session.finish_reframe(Point { x: 48, y: 15 }, &frozen),
            (true, true)
        );
        assert_eq!(
            session.rect(),
            Rect {
                x: 22,
                y: 17,
                w: 81,
                h: 51
            }
        );
        assert_ne!(session.image().pixel(Point { x: 28, y: 23 }), 0);
        assert!(session.undo(&frozen));
        assert_eq!(session.image().pixel(Point { x: 28, y: 23 }), 0);
    }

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
