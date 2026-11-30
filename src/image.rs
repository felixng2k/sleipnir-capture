use std::io::{self, BufWriter, Write};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn expanded(self, width: i32) -> Self {
        Self {
            x: self.x - width,
            y: self.y - width,
            w: self.w + 2 * width,
            h: self.h + 2 * width,
        }
    }

    pub fn between(a: Point, b: Point) -> Self {
        Self {
            x: a.x.min(b.x),
            y: a.y.min(b.y),
            w: (a.x - b.x).abs() + 1,
            h: (a.y - b.y).abs() + 1,
        }
    }

    pub fn right(self) -> i32 {
        self.x + self.w
    }

    pub fn bottom(self) -> i32 {
        self.y + self.h
    }

    pub fn contains(self, p: Point) -> bool {
        (self.x..self.right()).contains(&p.x) && (self.y..self.bottom()).contains(&p.y)
    }

    pub fn overlap(self, other: Self) -> i32 {
        (self.right().min(other.right()) - self.x.max(other.x)).max(0)
            * (self.bottom().min(other.bottom()) - self.y.max(other.y)).max(0)
    }

    pub fn clamp(self, p: Point) -> Point {
        Point {
            x: p.x.clamp(self.x, self.right() - 1),
            y: p.y.clamp(self.y, self.bottom() - 1),
        }
    }
}

#[derive(Clone)]
pub struct Image {
    pub width: i32,
    pub height: i32,
    // Little-endian BGRX, top row first. The high byte is ignored by GDI.
    pub pixels: Vec<u32>,
}

impl Image {
    pub fn bounds(&self) -> Rect {
        Rect {
            x: 0,
            y: 0,
            w: self.width,
            h: self.height,
        }
    }

    pub fn pixel(&self, p: Point) -> u32 {
        self.pixels[(p.y * self.width + p.x) as usize]
    }

    pub fn crop(&self, rect: Rect) -> Self {
        let mut pixels = Vec::with_capacity(rect.w as usize * rect.h as usize);
        for y in rect.y..rect.bottom() {
            let offset = (y * self.width + rect.x) as usize;
            pixels.extend_from_slice(&self.pixels[offset..offset + rect.w as usize]);
        }
        Self {
            width: rect.w,
            height: rect.h,
            pixels,
        }
    }

    pub fn dimmed(&self, percent: i32) -> Self {
        let mut result = self.clone();
        let brightness = (100 - percent) as u32;
        for pixel in &mut result.pixels {
            let [b, g, r, a] = pixel.to_le_bytes();
            let dim = |channel| (u32::from(channel) * brightness / 100) as u8;
            *pixel = u32::from_le_bytes([dim(b), dim(g), dim(r), a]);
        }
        result
    }

    pub fn write_png(&self, output: impl Write) -> io::Result<()> {
        let mut encoder = png::Encoder::new(
            BufWriter::new(output),
            self.width as u32,
            self.height as u32,
        );
        encoder.set_color(png::ColorType::Rgb);
        let mut writer = encoder.write_header()?;
        let mut stream = writer.stream_writer()?;
        let mut row = Vec::with_capacity(self.width as usize * 3);
        for pixels in self.pixels.chunks_exact(self.width as usize) {
            row.clear();
            for pixel in pixels {
                let [b, g, r, _] = pixel.to_le_bytes();
                row.extend_from_slice(&[r, g, b]);
            }
            stream.write_all(&row)?;
        }
        stream.finish()?;
        writer.finish()?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Tool {
    Ellipse,
    Rectangle,
    Arrow,
    Pen,
    Mosaic,
}

impl Tool {
    pub const ALL: [Self; 5] = [
        Self::Ellipse,
        Self::Rectangle,
        Self::Arrow,
        Self::Pen,
        Self::Mosaic,
    ];

    pub fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MosaicEffect {
    #[default]
    Mosaic,
    Blur,
}

impl MosaicEffect {
    pub const ALL: [Self; 2] = [Self::Mosaic, Self::Blur];

    pub fn label(self) -> &'static str {
        match self {
            Self::Mosaic => "Mosaic",
            Self::Blur => "Blur",
        }
    }

    pub fn size_label(self) -> &'static str {
        match self {
            Self::Mosaic => "Block size",
            Self::Blur => "Radius",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Style {
    pub rgb: u32,
    pub width: u8,
    pub opacity: u8,
    pub effect: MosaicEffect,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            rgb: 0xF5233E,
            width: 3,
            opacity: 100,
            effect: MosaicEffect::default(),
        }
    }
}

pub struct Stroke {
    pub tool: Tool,
    pub style: Style,
    pub start: Point,
    pub end: Point,
    pub points: Vec<Point>,
}

impl Stroke {
    pub fn translate(&mut self, dx: i32, dy: i32) {
        for point in [&mut self.start, &mut self.end]
            .into_iter()
            .chain(&mut self.points)
        {
            point.x += dx;
            point.y += dy;
        }
    }

    pub fn update(&mut self, p: Point) {
        self.end = p;
        if self.tool == Tool::Pen && self.points.last() != Some(&p) {
            self.points.push(p);
        }
    }

    pub fn render(&self, image: &mut Image) {
        if self.tool == Tool::Mosaic {
            match self.style.effect {
                MosaicEffect::Mosaic => self.render_mosaic(image),
                MosaicEffect::Blur => self.render_blur(image),
            }
            return;
        }
        let mut left = self.start.x.min(self.end.x);
        let mut top = self.start.y.min(self.end.y);
        let mut right = self.start.x.max(self.end.x);
        let mut bottom = self.start.y.max(self.end.y);
        for p in &self.points {
            left = left.min(p.x);
            top = top.min(p.y);
            right = right.max(p.x);
            bottom = bottom.max(p.y);
        }
        let pad = i32::from(self.style.width) + if self.tool == Tool::Arrow { 40 } else { 2 };
        let low = image.bounds().clamp(Point {
            x: left - pad,
            y: top - pad,
        });
        let high = image.bounds().clamp(Point {
            x: right + pad,
            y: bottom + pad,
        });
        let area = Rect::between(low, high);
        let mut mask = Mask {
            area,
            radius: f32::from(self.style.width) * 0.5,
            pixels: vec![0; area.w as usize * area.h as usize],
        };
        let a = (self.start.x as f32, self.start.y as f32);
        let b = (self.end.x as f32, self.end.y as f32);
        match self.tool {
            Tool::Pen => {
                let mut previous = a;
                for p in &self.points {
                    let next = (p.x as f32, p.y as f32);
                    mask.segment(previous, next);
                    previous = next;
                }
                mask.segment(previous, b);
            }
            Tool::Rectangle => {
                let c = (b.0, a.1);
                let d = (a.0, b.1);
                for (from, to) in [(a, c), (c, b), (b, d), (d, a)] {
                    mask.segment(from, to);
                }
            }
            Tool::Ellipse => {
                let rx = (b.0 - a.0).abs() / 2.0;
                let ry = (b.1 - a.1).abs() / 2.0;
                let cx = (a.0 + b.0) / 2.0;
                let cy = (a.1 + b.1) / 2.0;
                let steps = (std::f32::consts::TAU * rx.max(ry) / 4.0).ceil().max(12.0) as usize;
                let mut previous = (cx + rx, cy);
                for step in 1..=steps {
                    let angle = std::f32::consts::TAU * step as f32 / steps as f32;
                    let next = (cx + rx * angle.cos(), cy + ry * angle.sin());
                    mask.segment(previous, next);
                    previous = next;
                }
            }
            Tool::Arrow => {
                mask.segment(a, b);
                let dx = b.0 - a.0;
                let dy = b.1 - a.1;
                let distance = dx.hypot(dy);
                if distance > 0.0 {
                    let head = (f32::from(self.style.width) * 3.0 + 6.0)
                        .min(40.0)
                        .min(distance);
                    let ux = dx / distance;
                    let uy = dy / distance;
                    for side in [-0.47, 0.47] {
                        mask.segment(
                            b,
                            (b.0 - head * (ux + side * uy), b.1 - head * (uy - side * ux)),
                        );
                    }
                }
            }
            Tool::Mosaic => unreachable!(),
        }
        mask.blend(image, self.style);
    }

    fn render_blur(&self, image: &mut Image) {
        let area = Rect::between(self.start, self.end);
        let left = area.x.max(0);
        let top = area.y.max(0);
        let right = area.right().min(image.width);
        let bottom = area.bottom().min(image.height);
        if left >= right || top >= bottom {
            return;
        }
        let (left, top) = (left as usize, top as usize);
        let width = right as usize - left;
        let height = bottom as usize - top;
        let stride = image.width as usize;
        let radius = usize::from(self.style.width.max(1));
        let mut horizontal = vec![0; width * height];

        for y in 0..height {
            let start = (top + y) * stride + left;
            blur_line(
                width,
                radius,
                |x| image.pixels[start + x],
                |x, pixel| {
                    horizontal[y * width + x] = pixel;
                },
            );
        }
        for x in 0..width {
            blur_line(
                height,
                radius,
                |y| horizontal[y * width + x],
                |y, pixel| {
                    image.pixels[(top + y) * stride + left + x] = pixel;
                },
            );
        }
    }

    fn render_mosaic(&self, image: &mut Image) {
        let area = Rect::between(self.start, self.end);
        let left = area.x.max(0);
        let top = area.y.max(0);
        let right = area.right().min(image.width);
        let bottom = area.bottom().min(image.height);
        if left >= right || top >= bottom {
            return;
        }
        let block = i32::from(self.style.width.max(1));
        let first_x = left - (left - area.x) % block;
        let first_y = top - (top - area.y) % block;
        let stride = image.width as usize;
        for block_y in (first_y..bottom).step_by(block as usize) {
            let y0 = block_y.max(top) as usize;
            let y1 = (block_y + block).min(bottom) as usize;
            for block_x in (first_x..right).step_by(block as usize) {
                let x0 = block_x.max(left) as usize;
                let x1 = (block_x + block).min(right) as usize;
                let mut sums = [0u32; 3];
                for y in y0..y1 {
                    for pixel in &image.pixels[y * stride + x0..y * stride + x1] {
                        let [b, g, r, _] = pixel.to_le_bytes();
                        sums[0] += u32::from(b);
                        sums[1] += u32::from(g);
                        sums[2] += u32::from(r);
                    }
                }
                let count = ((x1 - x0) * (y1 - y0)) as u32;
                let [b, g, r] = sums.map(|sum| (sum / count) as u8);
                let color = u32::from_le_bytes([b, g, r, 255]);
                for y in y0..y1 {
                    image.pixels[y * stride + x0..y * stride + x1].fill(color);
                }
            }
        }
    }
}

// Average a moving window, clipped to the ends of the selected line.
fn blur_line(
    len: usize,
    radius: usize,
    read: impl Fn(usize) -> u32,
    mut write: impl FnMut(usize, u32),
) {
    let mut sums = [0u32; 3];
    let channels = |index| {
        let [b, g, r, _] = read(index).to_le_bytes();
        [b, g, r].map(u32::from)
    };
    let mut start = 0;
    let mut end = 0;
    for i in 0..len {
        let next_start = i.saturating_sub(radius);
        let next_end = (i + radius + 1).min(len);
        while end < next_end {
            for (sum, value) in sums.iter_mut().zip(channels(end)) {
                *sum += value;
            }
            end += 1;
        }
        if start < next_start {
            for (sum, value) in sums.iter_mut().zip(channels(start)) {
                *sum -= value;
            }
            start += 1;
        }
        let count = (end - start) as u32;
        let [b, g, r] = sums.map(|sum| (sum / count) as u8);
        write(i, u32::from_le_bytes([b, g, r, 255]));
    }
}

struct Mask {
    area: Rect,
    radius: f32,
    pixels: Vec<u8>,
}

impl Mask {
    fn segment(&mut self, (ax, ay): (f32, f32), (bx, by): (f32, f32)) {
        let extent = self.radius + 0.5;
        let dx = bx - ax;
        let dy = by - ay;
        let length_sq = dx * dx + dy * dy;
        let top = ((ay.min(by) - extent).floor() as i32).max(self.area.y);
        let bottom = ((ay.max(by) + extent).ceil() as i32).min(self.area.bottom() - 1);
        for y in top..=bottom {
            let (t_min, t_max) = if dy == 0.0 {
                (0.0, 1.0)
            } else {
                let t1 = (y as f32 - extent - ay) / dy;
                let t2 = (y as f32 + extent - ay) / dy;
                (t1.min(t2).clamp(0.0, 1.0), t1.max(t2).clamp(0.0, 1.0))
            };
            let x1 = ax + t_min * dx;
            let x2 = ax + t_max * dx;
            let left = ((x1.min(x2) - extent).floor() as i32).max(self.area.x);
            let right = ((x1.max(x2) + extent).ceil() as i32).min(self.area.right() - 1);
            for x in left..=right {
                let ox = x as f32 - ax;
                let oy = y as f32 - ay;
                let t = if length_sq == 0.0 {
                    0.0
                } else {
                    ((ox * dx + oy * dy) / length_sq).clamp(0.0, 1.0)
                };
                let distance = (ox - dx * t).hypot(oy - dy * t);
                let coverage = ((extent - distance).clamp(0.0, 1.0) * 255.0).round() as u8;
                let offset = ((y - self.area.y) * self.area.w + x - self.area.x) as usize;
                self.pixels[offset] = self.pixels[offset].max(coverage);
            }
        }
    }

    fn blend(self, image: &mut Image, style: Style) {
        let [blue, green, red, _] = style.rgb.to_le_bytes();
        for (row, coverage) in self.pixels.chunks_exact(self.area.w as usize).enumerate() {
            let start = (self.area.y as usize + row) * image.width as usize + self.area.x as usize;
            for (pixel, coverage) in image.pixels[start..].iter_mut().zip(coverage) {
                if *coverage == 0 {
                    continue;
                }
                let alpha = u32::from(*coverage) * u32::from(style.opacity);
                let mix = |src: u8, dst: u8| {
                    ((u32::from(src) * alpha + u32::from(dst) * (25_500 - alpha) + 12_750) / 25_500)
                        as u8
                };
                let [b, g, r, _] = pixel.to_le_bytes();
                *pixel = u32::from_le_bytes([mix(blue, b), mix(green, g), mix(red, r), 255]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mosaic_averages_only_pixels_inside_the_clipped_rectangle() {
        let mut image = Image {
            width: 4,
            height: 1,
            pixels: vec![0, 0x406080, 0x804060, 0xFFFFFF],
        };
        let stroke = Stroke {
            tool: Tool::Mosaic,
            style: Style {
                width: 2,
                ..Style::default()
            },
            start: Point { x: -1, y: 0 },
            end: Point { x: 2, y: 0 },
            points: Vec::new(),
        };
        stroke.render(&mut image);
        assert_eq!(image.pixels, [0xFF000000, 0xFF605070, 0xFF605070, 0xFFFFFF]);
    }

    #[test]
    fn blur_smooths_both_axes_and_respects_selection_edges() {
        let mut image = Image {
            width: 5,
            height: 5,
            pixels: vec![0; 25],
        };
        image.pixels[12] = 0xFFFFFF;
        image.pixels[10] = 0x0000FF;
        let stroke = Stroke {
            tool: Tool::Mosaic,
            style: Style {
                width: 1,
                effect: MosaicEffect::Blur,
                ..Style::default()
            },
            start: Point { x: 1, y: 1 },
            end: Point { x: 3, y: 3 },
            points: Vec::new(),
        };
        stroke.render(&mut image);
        assert_eq!(image.pixels[10], 0x0000FF);
        assert_eq!(image.pixels[12], 0xFF1C1C1C);
        assert_eq!(image.pixels[11], 0xFF2A2A2A);
        assert_eq!(image.pixels[7], 0xFF2A2A2A);
        assert_eq!(image.pixels[6], 0xFF3F3F3F);
    }

    #[test]
    fn repeated_segments_blend_once_within_one_stroke() {
        let mut image = Image {
            width: 5,
            height: 5,
            pixels: vec![0; 25],
        };
        let start = Point { x: 1, y: 2 };
        let end = Point { x: 3, y: 2 };
        let stroke = Stroke {
            tool: Tool::Pen,
            style: Style {
                rgb: 0xFF0000,
                width: 1,
                opacity: 50,
                ..Style::default()
            },
            start,
            end,
            points: vec![end, start, end],
        };
        stroke.render(&mut image);
        assert_eq!(image.pixel(Point { x: 2, y: 2 }), 0xFF800000);
        assert_eq!(image.pixel(Point { x: 2, y: 1 }), 0);
    }

    #[test]
    fn cropped_png_preserves_rgb_and_row_order() {
        let source = Image {
            width: 2,
            height: 2,
            pixels: vec![0, 0x010203, 0, 0xAABBCC],
        };
        let crop = source.crop(Rect {
            x: 1,
            y: 0,
            w: 1,
            h: 2,
        });
        let mut png = Vec::new();
        crop.write_png(&mut png).unwrap();
        let mut decoder = png::Decoder::new(std::io::Cursor::new(png))
            .read_info()
            .unwrap();
        let mut pixels = [0; 6];
        let frame = decoder.next_frame(&mut pixels).unwrap();
        assert_eq!((frame.width, frame.height), (1, 2));
        assert_eq!(pixels, [1, 2, 3, 0xAA, 0xBB, 0xCC]);
    }
}
