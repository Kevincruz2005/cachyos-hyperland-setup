// SPDX-License-Identifier: MIT
use cairo::{Context, Extend, Filter, Format, ImageSurface, LineCap, LineJoin, Operator};
use std::{collections::VecDeque, f64::consts::PI, fs::File, path::Path};
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub type Point = (f64, f64);
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tool {
    Pen,
    Arrow,
    Rectangle,
    Blur,
    Cover,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}
pub fn selection(x: f64, y: f64, w: f64, h: f64, iw: i32, ih: i32, vw: f64, vh: f64) -> Rect {
    let sx = iw as f64 / vw.max(1.);
    let sy = ih as f64 / vh.max(1.);
    let l = (x * sx).floor().clamp(0., iw as f64) as i32;
    let t = (y * sy).floor().clamp(0., ih as f64) as i32;
    let r = ((x + w) * sx).ceil().clamp(l as f64, iw as f64) as i32;
    let b = ((y + h) * sy).ceil().clamp(t as f64, ih as f64) as i32;
    Rect {
        x: l,
        y: t,
        w: r - l,
        h: b - t,
    }
}
pub fn read_png(path: &Path) -> Result<ImageSurface> {
    Ok(ImageSurface::create_from_png(&mut File::open(path)?)?)
}
pub fn write_png(surface: &ImageSurface, path: &Path) -> Result<()> {
    let mut file = File::create(path)?;
    surface.write_to_png(&mut file)?;
    file.sync_all()?;
    Ok(())
}
pub fn copy_region(surface: &ImageSurface, r: Rect) -> Result<ImageSurface> {
    let out = ImageSurface::create(Format::ARgb32, r.w, r.h)?;
    let c = Context::new(&out)?;
    c.set_source_surface(surface, -r.x as f64, -r.y as f64)?;
    c.paint()?;
    Ok(out)
}
pub fn shape(
    c: &Context,
    tool: Tool,
    points: &[Point],
    color: (f64, f64, f64),
    width: f64,
) -> Result<()> {
    if points.is_empty() {
        return Ok(());
    }
    let (x, y) = points[0];
    let (ex, ey) = *points.last().unwrap();
    c.set_source_rgb(color.0, color.1, color.2);
    c.set_line_width(width);
    c.set_line_cap(LineCap::Round);
    c.set_line_join(LineJoin::Round);
    match tool {
        Tool::Pen => {
            if points.len() == 1 {
                c.arc(x, y, width / 2., 0., 2. * PI);
                c.fill()?;
                return Ok(());
            }
            c.move_to(x, y);
            for &(px, py) in &points[1..] {
                c.line_to(px, py);
            }
        }
        Tool::Rectangle => c.rectangle(x.min(ex), y.min(ey), (ex - x).abs(), (ey - y).abs()),
        Tool::Arrow => {
            c.move_to(x, y);
            c.line_to(ex, ey);
            let a = (ey - y).atan2(ex - x);
            let head = (width * 4.).max(16.);
            for side in [-1., 1.] {
                c.move_to(ex, ey);
                c.line_to(
                    ex - head * (a + side * PI / 6.).cos(),
                    ey - head * (a + side * PI / 6.).sin(),
                );
            }
        }
        _ => return Ok(()),
    }
    c.stroke()?;
    Ok(())
}
pub struct Image {
    pub surface: ImageSurface,
    history: VecDeque<(Rect, ImageSurface)>,
    pub bytes: usize,
    pub budget: usize,
    pub limit: usize,
}
impl Image {
    pub fn new(source: &ImageSurface) -> Result<Self> {
        Ok(Self {
            surface: copy_region(
                source,
                Rect {
                    x: 0,
                    y: 0,
                    w: source.width(),
                    h: source.height(),
                },
            )?,
            history: VecDeque::new(),
            bytes: 0,
            budget: 64 * 1024 * 1024,
            limit: 20,
        })
    }
    pub fn can_undo(&self) -> bool {
        !self.history.is_empty()
    }
    pub fn apply(
        &mut self,
        tool: Tool,
        points: &[Point],
        color: (f64, f64, f64),
        width: f64,
    ) -> Result<bool> {
        if points.is_empty() {
            return Ok(false);
        }
        let iw = self.surface.width();
        let ih = self.surface.height();
        let points: Vec<_> = points
            .iter()
            .take(20000)
            .map(|&(x, y)| (x.clamp(0., iw as f64), y.clamp(0., ih as f64)))
            .collect();
        let pad = match tool {
            Tool::Arrow => (width * 5.).max(18.),
            Tool::Blur | Tool::Cover => 0.,
            _ => width + 2.,
        };
        let left = (points.iter().map(|p| p.0).fold(f64::INFINITY, f64::min) - pad)
            .floor()
            .max(0.) as i32;
        let top = (points.iter().map(|p| p.1).fold(f64::INFINITY, f64::min) - pad)
            .floor()
            .max(0.) as i32;
        let right = (points.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max) + pad)
            .ceil()
            .min(iw as f64) as i32;
        let bottom = (points.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max) + pad)
            .ceil()
            .min(ih as f64) as i32;
        let r = Rect {
            x: left,
            y: top,
            w: right - left,
            h: bottom - top,
        };
        if r.w <= 0 || r.h <= 0 {
            return Ok(false);
        }
        let cost = r.w as usize * r.h as usize * 4;
        if cost > self.budget {
            return Err("Select a smaller area; this edit exceeds the 64 MiB undo limit.".into());
        }
        let before = copy_region(&self.surface, r)?;
        let c = Context::new(&self.surface)?;
        c.rectangle(r.x as f64, r.y as f64, r.w as f64, r.h as f64);
        c.clip();
        let result = (|| -> Result<()> {
            match tool {
                Tool::Cover => {
                    c.set_source_rgb(0., 0., 0.);
                    c.paint()?
                }
                Tool::Blur => {
                    let sw = (r.w + 17) / 18;
                    let sh = (r.h + 17) / 18;
                    let small = ImageSurface::create(Format::ARgb32, sw, sh)?;
                    let down = Context::new(&small)?;
                    down.scale(sw as f64 / r.w as f64, sh as f64 / r.h as f64);
                    down.set_source_surface(&before, 0., 0.)?;
                    down.source().set_filter(Filter::Best);
                    down.source().set_extend(Extend::Pad);
                    down.paint()?;
                    c.translate(r.x as f64, r.y as f64);
                    c.scale(r.w as f64 / sw as f64, r.h as f64 / sh as f64);
                    c.set_source_surface(&small, 0., 0.)?;
                    c.source().set_filter(Filter::Bilinear);
                    c.source().set_extend(Extend::Pad);
                    c.paint()?;
                }
                _ => shape(&c, tool, &points, color, width)?,
            }
            Ok(())
        })();
        if let Err(error) = result {
            Self::restore(&self.surface, r, &before)?;
            return Err(error);
        }
        while !self.history.is_empty()
            && (self.bytes + cost > self.budget || self.history.len() >= self.limit)
        {
            let (old, _) = self.history.pop_front().unwrap();
            self.bytes -= old.w as usize * old.h as usize * 4;
        }
        self.history.push_back((r, before));
        self.bytes += cost;
        Ok(true)
    }
    fn restore(surface: &ImageSurface, r: Rect, before: &ImageSurface) -> Result<()> {
        let c = Context::new(surface)?;
        c.set_operator(Operator::Source);
        c.set_source_surface(before, r.x as f64, r.y as f64)?;
        c.rectangle(r.x as f64, r.y as f64, r.w as f64, r.h as f64);
        c.fill()?;
        Ok(())
    }
    pub fn undo(&mut self) -> Result<bool> {
        if let Some((r, before)) = self.history.pop_back() {
            Self::restore(&self.surface, r, &before)?;
            self.bytes -= r.w as usize * r.h as usize * 4;
            Ok(true)
        } else {
            Ok(false)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> ImageSurface {
        let s = ImageSurface::create(Format::ARgb32, 120, 80).unwrap();
        let c = Context::new(&s).unwrap();
        c.set_source_rgb(1., 1., 1.);
        c.paint().unwrap();
        c.set_source_rgb(0., 0., 0.);
        for x in (0..120).step_by(4) {
            c.rectangle(x as f64, 0., 2., 80.);
            c.fill().unwrap()
        }
        s
    }
    fn pixels(s: &ImageSurface) -> Vec<u8> {
        let mut bytes = Vec::new();
        s.with_data(|d| bytes.extend_from_slice(d)).unwrap();
        bytes
    }
    #[test]
    fn all_tools_undo_exactly() {
        for tool in [
            Tool::Pen,
            Tool::Arrow,
            Tool::Rectangle,
            Tool::Blur,
            Tool::Cover,
        ] {
            let original = fixture();
            let before = pixels(&original);
            let mut image = Image::new(&original).unwrap();
            assert!(
                image
                    .apply(tool, &[(30., 25.), (70., 50.)], (1., 0., 0.), 4.)
                    .unwrap()
            );
            assert_ne!(pixels(&image.surface), before);
            assert_eq!(pixels(&original), before);
            assert!(image.undo().unwrap());
            assert_eq!(pixels(&image.surface), before);
            assert_eq!(image.bytes, 0);
            assert!(!image.undo().unwrap())
        }
    }
    #[test]
    fn cover_only_changes_selection() {
        let s = fixture();
        let mut im = Image::new(&s).unwrap();
        im.apply(Tool::Cover, &[(60., 40.), (20., 10.)], (1., 0., 0.), 4.)
            .unwrap();
        let a = pixels(&s);
        let b = pixels(&im.surface);
        for y in 0..80 {
            for x in 0..120 {
                let i = (y * 120 + x) * 4;
                if (20..60).contains(&x) && (10..40).contains(&y) {
                    assert_eq!(&b[i..i + 4], &[0, 0, 0, 255])
                } else {
                    assert_eq!(&a[i..i + 4], &b[i..i + 4])
                }
            }
        }
    }
    #[test]
    fn history_is_bounded() {
        let mut im = Image::new(&fixture()).unwrap();
        im.budget = 3200;
        im.limit = 3;
        for _ in 0..25 {
            im.apply(Tool::Cover, &[(10., 10.), (30., 30.)], (0., 0., 0.), 4.)
                .unwrap();
            assert!(im.bytes <= 3200);
            assert!(im.history.len() <= 3)
        }
        let before = pixels(&im.surface);
        assert!(
            im.apply(Tool::Cover, &[(0., 0.), (120., 80.)], (0., 0., 0.), 4.)
                .is_err()
        );
        assert_eq!(pixels(&im.surface), before)
    }
    #[test]
    fn fractional_coordinates() {
        for scale in [1., 1.25, 1.5, 2.] {
            let r = selection(
                0.,
                0.,
                1920. / scale,
                1080. / scale,
                1920,
                1080,
                1920. / scale,
                1080. / scale,
            );
            assert_eq!(
                r,
                Rect {
                    x: 0,
                    y: 0,
                    w: 1920,
                    h: 1080
                }
            );
            let r = selection(
                1800. / scale,
                1000. / scale,
                120. / scale,
                80. / scale,
                1920,
                1080,
                1920. / scale,
                1080. / scale,
            );
            assert_eq!(
                r,
                Rect {
                    x: 1800,
                    y: 1000,
                    w: 120,
                    h: 80
                }
            )
        }
    }
    #[test]
    fn tiny_blur_is_noop() {
        let mut im = Image::new(&fixture()).unwrap();
        assert!(
            !im.apply(Tool::Blur, &[(5., 5.), (5., 5.)], (0., 0., 0.), 4.)
                .unwrap()
        )
    }
    #[test]
    fn png_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let s = fixture();
        let path = dir.path().join("test.png");
        write_png(&s, &path).unwrap();
        assert_eq!(pixels(&read_png(&path).unwrap()), pixels(&s))
    }
    #[test]
    fn blur_low_pass() {
        let mut im = Image::new(&fixture()).unwrap();
        im.apply(Tool::Blur, &[(20., 10.), (100., 70.)], (0., 0., 0.), 4.)
            .unwrap();
        let b = pixels(&im.surface);
        let v: Vec<_> = (25..95).map(|x| b[(40 * 120 + x) * 4]).collect();
        assert!(*v.iter().max().unwrap() - *v.iter().min().unwrap() < 100);
        assert!(v.iter().any(|x| *x > 30 && *x < 225))
    }
}
