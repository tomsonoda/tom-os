// SPDX-License-Identifier: GPL-2.0-only
//! The screen, fonts and 2D drawing.

use alloc::vec::Vec;

use crate::arch::display;
use crate::rt::KCell;

/// A rectangle of pixels (0x00RRGGBB) with a clip rectangle. C code shares
/// this layout (`surface` in kernel/tomos.h).
///
/// Whoever sets `px`, `w` and `h` promises that `px` points to `w * h`
/// pixels. The clip rectangle is not trusted: drawing clamps it to the
/// surface, so the methods cannot write outside the pixels.
#[repr(C)]
pub struct Surface {
    px: *mut u32,
    pub w: i32,
    pub h: i32,
    pub cx0: i32,
    pub cy0: i32,
    /// exclusive upper bounds
    pub cx1: i32,
    pub cy1: i32,
}

/// How near each pixel of a 3D view is, so that of two things the nearer
/// one is seen at every pixel, in whatever order they are drawn (sorting
/// whole sides by their distance cannot do that: a long wall is both
/// nearer and farther than what stands beside it, and things came and went
/// as the camera moved). One for each app that draws 3D; the kit's g3d
/// uses it.
#[derive(Default)]
pub struct World {
    /// 1 / distance of what each pixel of the view shows (0: nothing yet)
    near: Vec<u32>,
    /// the view's place on the canvas: x0, y0, x1, y1
    view: (i32, i32, i32, i32),
    /// the light, as seen from the camera (x right, y up, z ahead)
    light: [f32; 3],
    hero: Option<Hero>,
}

/// The character the camera follows: what stands before it is seen through.
struct Hero {
    x: f64,
    y: f64,
    /// how far round the character on the screen it must stay free
    r: f64,
    /// 1 / distance, as in `World::near`: what is nearer than this and
    /// before the character is seen through
    front: u32,
    /// solid up to `solid`, then thinner and thinner, gone at `gone`
    solid: u32,
    gone: u32,
}

/// 1 / distance as a whole number (the kit draws nothing nearer than 0.05).
const NEAR_ONE: f64 = (1u32 << 24) as f64;
/// The order in which the pixels of a side that is seen through go.
const DITHER: [[u32; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

impl World {
    /// A new picture in the part x, y, w, h of a canvas of size `canvas`.
    /// `hero`: x, y, radius on the screen and distance of the character.
    /// False when there is no memory for it.
    pub fn begin(&mut self, view: (i32, i32, i32, i32), canvas: (i32, i32), light: [f32; 3], hero: Option<[f64; 4]>) -> bool {
        let (x0, y0) = (view.0.clamp(0, canvas.0), view.1.clamp(0, canvas.1));
        let x1 = view.0.saturating_add(view.2).clamp(x0, canvas.0);
        let y1 = view.1.saturating_add(view.3).clamp(y0, canvas.1);
        let size = (x1 - x0) as usize * (y1 - y0) as usize;
        self.view = (0, 0, 0, 0);
        self.near.clear();
        if self.near.try_reserve_exact(size).is_err() {
            return false;
        }
        self.near.resize(size, 0);
        self.view = (x0, y0, x1, y1);
        self.light = light;
        self.hero = hero.filter(|h| h[3] > 1.5).map(|[x, y, r, z]| Hero {
            x,
            y,
            r,
            front: (NEAR_ONE / (z - 1.0)) as u32,
            solid: (NEAR_ONE / (z * 0.85)) as u32,
            gone: (NEAR_ONE / (z * 0.5)) as u32,
        });
        true
    }

    /// Where a shape is drawn, for a test run: its box inside the view.
    pub fn inside(&self, x0: f64, y0: f64, x1: f64, y1: f64) -> Option<(i32, i32, i32, i32)> {
        let v = self.view;
        let (a, b) = ((x0 as i32).max(v.0), (y0 as i32).max(v.1));
        let (c, d) = ((x1 as i32).min(v.2), (y1 as i32).min(v.3));
        (a < c && b < d).then_some((a, b, c - a, d - b))
    }

    /// The view, when it fits the surface (an app may have changed its
    /// canvas since `begin`).
    fn fits(&self, s: &Surface) -> Option<(i32, i32, i32, i32)> {
        let v = self.view;
        (!s.px.is_null() && v.0 < v.2 && v.1 < v.3 && v.2 <= s.w && v.3 <= s.h).then_some(v)
    }

    /// A flat side with corners (x, y on the canvas, distance), in order
    /// around it, no corner pointing in. `solid`: never seen through.
    pub fn side(&mut self, s: &mut Surface, p: &[(f64, f64, f64)], c: u32, solid: bool) {
        let Some(v) = self.fits(s) else { return };
        if p.len() < 3 || p.iter().any(|q| !(q.0.is_finite() && q.1.is_finite() && q.2 > 0.0)) {
            return;
        }
        // 1 / distance changes evenly over the screen: how fast, taken from
        // the three corners that span the most
        let one = |q: &(f64, f64, f64)| 1.0 / q.2;
        let (mut det, mut dx, mut dy) = (0.0f64, 0.0, 0.0);
        for i in 1..p.len() - 1 {
            let (ax, ay, aw) = (p[i].0 - p[0].0, p[i].1 - p[0].1, one(&p[i]) - one(&p[0]));
            let (bx, by, bw) = (p[i + 1].0 - p[0].0, p[i + 1].1 - p[0].1, one(&p[i + 1]) - one(&p[0]));
            let d = ax * by - ay * bx;
            if d.abs() > det.abs() {
                (det, dx, dy) = (d, (aw * by - bw * ay) / d, (bw * ax - aw * bx) / d);
            }
        }
        if det.abs() < 1e-3 {
            return; // seen from its edge
        }
        let (mut lo, mut hi, mut top, mut bottom) = (f64::MAX, 0.0f64, f64::MAX, f64::MIN);
        for q in p {
            (lo, hi) = (lo.min(one(q)), hi.max(one(q)));
            (top, bottom) = (top.min(q.1), bottom.max(q.1));
        }
        let hero = self.hero.as_ref().filter(|h| !solid && (hi * NEAR_ONE) as u32 > h.front.min(h.solid));
        let width = (v.2 - v.0) as usize;
        let y0 = libm::ceil(top - 0.5).max(v.1 as f64) as i32;
        let y1 = libm::ceil(bottom - 0.5).min(v.3 as f64) as i32;
        for y in y0..y1 {
            let yc = y as f64 + 0.5;
            let (mut left, mut right) = (f64::MAX, f64::MIN);
            for i in 0..p.len() {
                // (each edge from its upper end: two sides that share one
                // find the same place, and leave no gap)
                let (mut a, mut b) = (&p[i], &p[(i + 1) % p.len()]);
                if (a.1, a.0) > (b.1, b.0) {
                    core::mem::swap(&mut a, &mut b);
                }
                if a.1 <= yc && b.1 > yc {
                    let x = a.0 + (b.0 - a.0) * ((yc - a.1) / (b.1 - a.1));
                    (left, right) = (left.min(x), right.max(x));
                }
            }
            if left > right {
                continue;
            }
            let x0 = libm::ceil(left - 0.5).max(v.0 as f64) as i32;
            let x1 = libm::ceil(right - 0.5).min(v.2 as f64) as i32;
            if x0 >= x1 {
                continue;
            }
            // (8 more bits than are kept, for the small steps)
            let at = |x: i32| {
                let w = one(&p[0]) + dx * (x as f64 + 0.5 - p[0].0) + dy * (yc - p[0].1);
                (w.clamp(lo, hi) * NEAR_ONE * 256.0) as i64
            };
            let (first, last) = (at(x0), at(x1 - 1));
            let step = (last - first) / i64::from((x1 - x0 - 1).max(1));
            let begin = (y - v.1) as usize * width;
            let near = &mut self.near[begin + (x0 - v.0) as usize..begin + (x1 - v.0) as usize];
            let mut w = first;
            for (i, (px, n)) in s.row(y as usize, x0 as usize, x1 as usize).iter_mut().zip(near).enumerate() {
                let d = (w >> 8) as u32;
                w += step;
                // (of two at the same place the later one is seen: a road
                // on the ground, a window on a wall)
                if d + (*n >> 11) >= *n && hero.is_none_or(|h| h.shows(x0 + i as i32, y, d)) {
                    *px = c;
                    *n = d.max(*n);
                }
            }
        }
    }

    /// A ball: its middle (x, y on the canvas, distance z), its radius `r`
    /// on the canvas and `size` in the world. `lit`: shaded, else all one
    /// color (a light).
    #[allow(clippy::too_many_arguments)]
    pub fn ball(&mut self, s: &mut Surface, x: f64, y: f64, z: f64, r: f64, size: f64, c: u32, lit: bool) {
        let Some(v) = self.fits(s) else { return };
        if !(x.is_finite() && y.is_finite() && r > 0.0 && r < 1e5 && z > 0.0 && size >= 0.0) {
            return;
        }
        let w = (NEAR_ONE / z).min(NEAR_ONE * 20.0) as f32;
        // how much nearer its front is than its middle
        let bulge = (size / z).min(1.0) as f32;
        let hero = self.hero.as_ref().filter(|h| (w * (1.0 + bulge)) as u32 > h.front.min(h.solid));
        let width = (v.2 - v.0) as usize;
        let inv = (1.0 / r) as f32;
        let (cr, cg, cb) = ((c >> 16 & 255) as f32, (c >> 8 & 255) as f32, (c & 255) as f32);
        let y0 = libm::ceil(y - r - 0.5).max(v.1 as f64) as i32;
        let y1 = libm::ceil(y + r - 0.5).min(v.3 as f64) as i32;
        for yy in y0..y1 {
            let ny = (y - (yy as f64 + 0.5)) as f32 * inv;
            let half = libm::sqrtf((1.0 - ny * ny).max(0.0)) as f64 * r;
            let x0 = libm::ceil(x - half - 0.5).max(v.0 as f64) as i32;
            let x1 = libm::ceil(x + half - 0.5).min(v.2 as f64) as i32;
            if x0 >= x1 {
                continue;
            }
            let begin = (yy - v.1) as usize * width;
            let near = &mut self.near[begin + (x0 - v.0) as usize..begin + (x1 - v.0) as usize];
            for (i, (px, n)) in s.row(yy as usize, x0 as usize, x1 as usize).iter_mut().zip(near).enumerate() {
                let nx = ((x0 + i as i32) as f64 + 0.5 - x) as f32 * inv;
                let nz = libm::sqrtf((1.0 - nx * nx - ny * ny).max(0.0));
                let d = (w * (1.0 + bulge * nz)) as u32;
                if d < *n || hero.is_some_and(|h| !h.shows(x0 + i as i32, yy, d)) {
                    continue;
                }
                *n = d;
                *px = if lit {
                    let l = nx * self.light[0] + ny * self.light[1] - nz * self.light[2];
                    let k = 0.68 + 0.32 * l.clamp(0.0, 1.0);
                    ((cr * k) as u32) << 16 | ((cg * k) as u32) << 8 | (cb * k) as u32
                } else {
                    c
                };
            }
        }
    }
}

impl Hero {
    /// Whether a pixel of something `d` near is drawn: what comes close to
    /// the camera thins out little by little, and what is before the
    /// character leaves only a trace.
    fn shows(&self, x: i32, y: i32, d: u32) -> bool {
        if d <= self.front.min(self.solid) {
            return true;
        }
        let order = DITHER[(y & 3) as usize][(x & 3) as usize];
        if d > self.solid {
            let left = self.gone.saturating_sub(d) as u64 * 16 / (self.gone - self.solid).max(1) as u64;
            if order as u64 >= left {
                return false;
            }
        }
        let (dx, dy) = (x as f64 - self.x, y as f64 - self.y);
        d <= self.front || dx * dx + dy * dy > self.r * self.r || order < 2
    }
}

impl Surface {
    pub const fn empty() -> Surface {
        Surface { px: core::ptr::null_mut(), w: 0, h: 0, cx0: 0, cy0: 0, cx1: 0, cy1: 0 }
    }

    /// # Safety
    /// `px` must point to `w * h` pixels that stay valid, and are not used
    /// through references elsewhere, while the surface is drawn on.
    pub unsafe fn new(px: *mut u32, w: i32, h: i32) -> Surface {
        Surface { px, w, h, cx0: 0, cy0: 0, cx1: w, cy1: h }
    }

    /// The part of a rectangle inside the clip rectangle and the surface,
    /// as (x0, y0, x1, y1).
    fn visible(&self, x: i32, y: i32, w: i32, h: i32) -> Option<(usize, usize, usize, usize)> {
        if self.px.is_null() {
            return None;
        }
        let x0 = x.max(self.cx0).max(0);
        let y0 = y.max(self.cy0).max(0);
        let x1 = x.saturating_add(w).min(self.cx1).min(self.w);
        let y1 = y.saturating_add(h).min(self.cy1).min(self.h);
        (x0 < x1 && y0 < y1).then_some((x0 as usize, y0 as usize, x1 as usize, y1 as usize))
    }

    /// The pixels x0..x1 of row y; the caller got the range from `visible`.
    fn row(&mut self, y: usize, x0: usize, x1: usize) -> &mut [u32] {
        assert!(x0 <= x1 && x1 <= self.w as usize && y < self.h as usize);
        // SAFETY: inside the w * h pixels (checked above)
        unsafe { core::slice::from_raw_parts_mut(self.px.add(y * self.w as usize + x0), x1 - x0) }
    }

    pub fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, c: u32) {
        let Some((x0, y0, x1, y1)) = self.visible(x, y, w, h) else { return };
        for yy in y0..y1 {
            self.row(yy, x0, x1).fill(c);
        }
    }

    /// A veil over a rectangle: every pixel half way to `c`.
    pub fn veil(&mut self, x: i32, y: i32, w: i32, h: i32, c: u32) {
        let Some((x0, y0, x1, y1)) = self.visible(x, y, w, h) else { return };
        let half = (c >> 1) & 0x7F7F7F;
        for yy in y0..y1 {
            for p in self.row(yy, x0, x1) {
                *p = ((*p >> 1) & 0x7F7F7F) + half;
            }
        }
    }

    /// A filled rectangle with rounded corners.
    pub fn round(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, c: u32) {
        let r = r.min(h / 2).min(w / 2);
        for row in 0..h {
            // distance into the corner: inset where the circle starts
            let d = if row < r {
                r - row
            } else if row >= h - r {
                row - (h - r - 1)
            } else {
                0
            };
            let mut inset = 0;
            if d > 0 {
                let dy = d as f64 - 0.5;
                inset = r - (libm::sqrt((r * r) as f64 - dy * dy) + 0.5) as i32;
            }
            self.fill(x + inset, y + row, w - 2 * inset, 1, c);
        }
    }

    pub fn pixel(&mut self, x: i32, y: i32, c: u32) {
        self.fill(x, y, 1, 1, c);
    }

    pub fn line(&mut self, mut x0: i32, mut y0: i32, x1: i32, y1: i32, c: u32) {
        let (dx, dy) = ((x1 as i64 - x0 as i64).abs(), -(y1 as i64 - y0 as i64).abs());
        let (sx, sy) = (if x0 < x1 { 1 } else { -1 }, if y0 < y1 { 1 } else { -1 });
        let mut err = dx + dy;
        // bound the work for wild coordinates
        for _ in 0..100_000 {
            self.pixel(x0, y0, c);
            if x0 == x1 && y0 == y1 {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x0 += sx;
            }
            if e2 <= dx {
                err += dx;
                y0 += sy;
            }
        }
    }

    /// A filled triangle (for 3D: a world is drawn as triangles, far ones
    /// first). Rows from the top corner to the bottom one; in each, the
    /// pixels whose centers are inside, so that triangles that share an
    /// edge leave no gap between them.
    pub fn triangle(&mut self, p: [(i32, i32); 3], c: u32) {
        // (corners far off the screen are fine, as for a wall beside a 3D
        // camera: only the rows on the screen are drawn, and the numbers,
        // at most 1e9 from Lua, stay well inside i64)
        let mut p = p.map(|(x, y)| (x as i64, y as i64));
        p.sort_by_key(|q| q.1);
        let [a, b, d] = p;
        if a.1 == d.1 {
            return;
        }
        let top = a.1.max(self.cy0.max(0) as i64);
        let bottom = d.1.min(self.cy1.min(self.h) as i64);
        // x where the edge from p to q crosses row y (at the pixel's center), rounded
        let at = |p: (i64, i64), q: (i64, i64), y: i64| -> i64 {
            let (num, den) = ((q.0 - p.0) * (2 * (y - p.1) + 1), 2 * (q.1 - p.1));
            p.0 + num.div_euclid(den) + i64::from(2 * num.rem_euclid(den) >= den)
        };
        for y in top..bottom {
            let long = at(a, d, y);
            let short = if y < b.1 { at(a, b, y) } else { at(b, d, y) };
            let (x0, x1) = (long.min(short).max(-1), long.max(short).min(self.w as i64 + 1));
            self.fill(x0 as i32, y as i32, (x1 - x0) as i32, 1, c);
        }
    }

    pub fn circle(&mut self, cx: i32, cy: i32, r: i32, c: u32, fill: bool) {
        if !(0..=4096).contains(&r) {
            return;
        }
        let (cx, cy) = (cx.clamp(-1_000_000, 1_000_000), cy.clamp(-1_000_000, 1_000_000));
        let (mut x, mut y, mut err) = (r, 0, 1 - r);
        while x >= y {
            if fill {
                self.fill(cx - x, cy + y, 2 * x + 1, 1, c);
                self.fill(cx - x, cy - y, 2 * x + 1, 1, c);
                self.fill(cx - y, cy + x, 2 * y + 1, 1, c);
                self.fill(cx - y, cy - x, 2 * y + 1, 1, c);
            } else {
                for (px, py) in [(x, y), (-x, y), (x, -y), (-x, -y), (y, x), (-y, x), (y, -x), (-y, -x)] {
                    self.pixel(cx + px, cy + py, c);
                }
            }
            y += 1;
            if err < 0 {
                err += 2 * y + 1;
            } else {
                x -= 1;
                err += 2 * (y - x) + 1;
            }
        }
    }

    /// Draws a glyph of `width` (8 or 16) x 16 dots, one bit per dot, rows
    /// from the top, left dot in the highest bit. `bg` None is transparent.
    fn bitmap(&mut self, x: i32, y: i32, width: i32, rows: impl Fn(usize) -> u32, fg: u32, bg: Option<u32>, scale: i32) {
        let scale = scale.clamp(1, 64);
        if self.visible(x, y, width * scale, 16 * scale).is_none() {
            return;
        }
        let top = 1u32 << (width - 1);
        if scale == 1 {
            if let Some((x0, y0, x1, y1)) = self.visible(x, y, width, 16) {
                for yy in y0..y1 {
                    let bits = rows((yy as i32 - y) as usize);
                    let first = (x0 as i32 - x) as u32;
                    for (col, p) in self.row(yy, x0, x1).iter_mut().enumerate() {
                        if bits & (top >> (first + col as u32)) != 0 {
                            *p = fg;
                        } else if let Some(bg) = bg {
                            *p = bg;
                        }
                    }
                }
            }
            return;
        }
        for row in 0..16 {
            let bits = rows(row as usize);
            for col in 0..width {
                let c = if bits & (top >> col) != 0 { Some(fg) } else { bg };
                if let Some(c) = c {
                    self.fill(x + col * scale, y + row * scale, scale, scale, c);
                }
            }
        }
    }

    /// An 8x16 character.
    pub fn glyph(&mut self, x: i32, y: i32, ch: u8, fg: u32, bg: Option<u32>, scale: i32) {
        let g = &FONT[ch as usize * 16..ch as usize * 16 + 16];
        self.bitmap(x, y, 8, |row| g[row] as u32, fg, bg, scale);
    }

    /// A 16x16 character of the Japanese font (see `font_wide`).
    pub fn glyph16(&mut self, x: i32, y: i32, g: &[u8; 32], fg: u32, bg: Option<u32>, scale: i32) {
        self.bitmap(x, y, 16, |row| (g[2 * row] as u32) << 8 | g[2 * row + 1] as u32, fg, bg, scale);
    }

    /// UTF-8 text; characters without a glyph are shown as '?'.
    pub fn text(&mut self, mut x: i32, y: i32, text: &[u8], fg: u32, bg: Option<u32>, scale: i32) {
        let scale = scale.clamp(1, 64);
        let mut rest = text;
        while !rest.is_empty() {
            let (cp, used) = utf8_decode(rest);
            rest = &rest[used..];
            if let Some(g) = font_wide(cp) {
                self.glyph16(x, y, g, fg, bg, scale);
                x = x.saturating_add(16 * scale);
            } else {
                self.glyph(x, y, if cp < 0x80 { cp as u8 } else { b'?' }, fg, bg, scale);
                x = x.saturating_add(8 * scale);
            }
        }
    }

    /// Copies an image of `sw` pixels per row to (dx, dy).
    pub fn blit(&mut self, dx: i32, dy: i32, src: &[u32], sw: i32) {
        if sw <= 0 {
            return;
        }
        let sh = (src.len() / sw as usize) as i32;
        let Some((x0, y0, x1, y1)) = self.visible(dx, dy, sw, sh) else { return };
        for y in y0..y1 {
            let from = (y as i32 - dy) as usize * sw as usize + (x0 as i32 - dx) as usize;
            self.row(y, x0, x1).copy_from_slice(&src[from..from + (x1 - x0)]);
        }
    }

    /// Draws an image stretched to dw x dh with nearest-neighbour sampling.
    /// Like blit_resize, but turned a quarter: the top of `src` goes to the
    /// right of the rectangle, its left side to the top (a picture made to
    /// be seen with the phone held sideways, its top edge to the left).
    pub fn blit_turned(&mut self, dx: i32, dy: i32, dw: i32, dh: i32, src: &[u32], sw: i32) {
        if dw <= 0 || dh <= 0 || sw <= 0 {
            return;
        }
        let sh = (src.len() / sw as usize) as i64;
        if sh == 0 {
            return;
        }
        let Some((x0, y0, x1, y1)) = self.visible(dx, dy, dw, dh) else { return };
        for y in y0..y1 {
            let sx = ((y as i64 - dy as i64) * sw as i64 / dh as i64) as usize;
            for (i, p) in self.row(y, x0, x1).iter_mut().enumerate() {
                let sy = sh - 1 - (x0 as i64 + i as i64 - dx as i64) * sh / dw as i64;
                *p = src[sy as usize * sw as usize + sx];
            }
        }
    }

    pub fn blit_resize(&mut self, dx: i32, dy: i32, dw: i32, dh: i32, src: &[u32], sw: i32) {
        if dw <= 0 || dh <= 0 || sw <= 0 {
            return;
        }
        let sh = (src.len() / sw as usize) as i64;
        if sh == 0 {
            return;
        }
        let Some((x0, y0, x1, y1)) = self.visible(dx, dy, dw, dh) else { return };
        for y in y0..y1 {
            let sy = ((y as i64 - dy as i64) * sh / dh as i64) as usize;
            let line = &src[sy * sw as usize..(sy + 1) * sw as usize];
            for (i, p) in self.row(y, x0, x1).iter_mut().enumerate() {
                *p = line[((x0 as i64 + i as i64 - dx as i64) * sw as i64 / dw as i64) as usize];
            }
        }
    }
}

// ------------------------------------------------------------------ text

/// Decodes one UTF-8 character: (code point, bytes used, at least 1).
/// Broken input gives '?'. `s` must not be empty.
pub fn utf8_decode(s: &[u8]) -> (u32, usize) {
    let c = s[0];
    let need = match c {
        0xF0.. => 3,
        0xE0.. => 2,
        0xC0.. => 1,
        _ => 0,
    };
    if c < 0x80 {
        return (c as u32, 1);
    }
    if c < 0xC0 || need >= s.len() {
        return ('?' as u32, 1);
    }
    let mut v = (c & (0x3F >> need)) as u32;
    for i in 1..=need {
        if s[i] & 0xC0 != 0x80 {
            return ('?' as u32, i);
        }
        v = v << 6 | (s[i] & 0x3F) as u32;
    }
    (v, need + 1)
}

/// The 8x16 font for ASCII (see tools/make_font.py): 256 glyphs of 16
/// rows, one byte per row.
static FONT: &[u8; 4096] = include_bytes!("../assets/font_8x16.bin");

/// The Japanese font (see tools/make_font.py): "TJF1", the number of
/// glyphs, their code points in ascending order, then 32 bytes per glyph.
static FONT_JA: &[u8] = include_bytes!("../assets/font_ja.bin");

/// The 16x16 glyph of a full-width character (two bytes per row), if the
/// font has it.
pub fn font_wide(cp: u32) -> Option<&'static [u8; 32]> {
    if !(0x80..=0xFFFF).contains(&cp) || !FONT_JA.starts_with(b"TJF1") {
        return None;
    }
    let n = u32::from_le_bytes(FONT_JA.get(4..8)?.try_into().ok()?) as usize;
    let codes = FONT_JA.get(8..8 + 2 * n)?;
    let code = |i: usize| u16::from_le_bytes([codes[2 * i], codes[2 * i + 1]]) as u32;
    let (mut lo, mut hi) = (0, n);
    while lo < hi {
        let mid = (lo + hi) / 2;
        if code(mid) == cp {
            let at = 8 + 2 * n + 32 * mid;
            return FONT_JA.get(at..at + 32)?.try_into().ok();
        }
        if code(mid) < cp {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    None
}

// ----------------------------------------------------------- framebuffer

/// The screen; set by `fb_init` only.
static SCREEN: KCell<Surface> = KCell::new(Surface::empty());

/// The screen is asleep: black, and nothing is drawn on it.
static ASLEEP: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub fn asleep() -> bool {
    ASLEEP.load(core::sync::atomic::Ordering::Relaxed)
}

/// Puts the screen to sleep (all of it black: a screen whose pixels make
/// their own light, like a phone's, then uses next to no power) or lets
/// it be drawn on again; the caller then draws everything anew.
pub fn sleep(on: bool) {
    ASLEEP.store(on, core::sync::atomic::Ordering::Relaxed);
    if !on {
        return;
    }
    let words = display::uncached();
    SCREEN.with(|fb| {
        if fb.px.is_null() {
            return;
        }
        for y in 0..fb.h as usize {
            let out = fb.row(y, 0, fb.w as usize);
            if words {
                for o in out.iter_mut() {
                    // SAFETY: an element of the row
                    unsafe { core::ptr::write_volatile(o, 0xFF00_0000) };
                }
            } else {
                out.fill(0xFF00_0000);
            }
        }
        display::present(0, 0, fb.w as usize, fb.h as usize);
    });
}

/// The screen's size in pixels (0 x 0 before `fb_init`).
pub fn screen_size() -> (i32, i32) {
    SCREEN.with(|s| (s.w, s.h))
}

/// Copies the rectangle x0..x1, y0..y1 of an image with `sw` pixels per row
/// to the screen, every pixel enlarged to a `scale` x `scale` block.
/// `line` is scratch space.
pub fn show(src: &[u32], sw: usize, (x0, y0, x1, y1): (usize, usize, usize, usize), scale: usize, line: &mut Vec<u32>) {
    let words = display::uncached();
    SCREEN.with(|fb| {
        let (fw, fh) = (fb.w as usize, fb.h as usize);
        if fb.px.is_null() || x0 >= x1 || x1 > sw || x1 * scale > fw || asleep() {
            return;
        }
        for y in y0..y1 {
            let Some(row) = src.get(y * sw + x0..y * sw + x1) else { return };
            line.clear();
            for &p in row {
                // opaque: some screens use the top byte as alpha
                line.extend(core::iter::repeat_n(p | 0xFF00_0000, scale));
            }
            for k in 0..scale {
                if y * scale + k < fh {
                    let out = fb.row(y * scale + k, x0 * scale, x1 * scale);
                    if words {
                        for (o, &p) in out.iter_mut().zip(line.iter()) {
                            // SAFETY: an element of the row
                            unsafe { core::ptr::write_volatile(o, p) };
                        }
                    } else {
                        out.copy_from_slice(line);
                    }
                }
            }
        }
        display::present(x0 * scale, y0 * scale, x1 * scale, y1 * scale);
    })
}

/// After a fatal error: a red screen with the message, for machines that
/// have no other way to show it (a phone has no serial port). Uses no heap
/// and does nothing if the screen is in use or not set up.
pub fn last_words(what: &str, details: &[u8]) {
    SCREEN.try_with(|fb| {
        if fb.px.is_null() {
            return;
        }
        let (w, h) = (fb.w, fb.h);
        let scale = (w / 360).max(1);
        fb.cx0 = 0;
        fb.cy0 = 0;
        fb.cx1 = w;
        fb.cy1 = h;
        fb.fill(0, 0, w, h, 0xFFB0_2A2A);
        fb.text(16 * scale, 40 * scale, what.as_bytes(), 0xFFFF_FFFF, None, scale);
        // the details, wrapped to the screen
        let per_line = ((w - 32 * scale) / (8 * scale)).max(1) as usize;
        for (n, chunk) in details.chunks(per_line).take(30).enumerate() {
            fb.text(16 * scale, (72 + 20 * n as i32) * scale, chunk, 0xFFFF_FFFF, None, scale);
        }
    });
}

/// Runs `f` with a surface over a buffer of `w` x `h` pixels.
pub fn draw_on<R>(px: &mut [u32], w: i32, h: i32, f: impl FnOnce(&mut Surface) -> R) -> R {
    assert!(w >= 0 && h >= 0 && px.len() >= w as usize * h as usize);
    // SAFETY: the buffer is large enough and is borrowed for as long as the surface lives
    f(&mut unsafe { Surface::new(px.as_mut_ptr(), w, h) })
}

/// Video memory in bytes; 0 if the machine has no display.
pub fn fb_vram() -> usize {
    display::vram()
}

/// Switches the display to `w` x `h` pixels: 0 on success, -2 if there is
/// too little video memory, -1 if graphics are unavailable or the mode
/// failed.
pub fn fb_init(w: i32, h: i32) -> i32 {
    if w <= 0 || h <= 0 || w > 0xFFFF || h > 0xFFFF || display::vram() == 0 {
        return -1;
    }
    if w as u64 * h as u64 * 4 > display::vram() as u64 {
        return -2;
    }
    let Some(pixels) = display::set_mode(w, h) else { return -1 };
    // SAFETY: the display now shows w * h pixels at this address, which
    // has at least that much video memory (checked above)
    SCREEN.with(|s| *s = unsafe { Surface::new(pixels, w, h) });
    0
}
