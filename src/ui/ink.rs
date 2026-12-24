//! Decode the USA title's Rodin A8 pages and battle number tiles once.
//! The sheet and metrics come from the mounted game, including replacements.
use super::{Box2, Ui};
use crate::iv_art::{read, replacement, sheet_image};
use std::collections::HashMap;
use tiny_skia::Pixmap;
use zakuro_core::memory::TextCodec;
use zakuro_fs::Title;
use zakuro_gpu::pack::Pack;
use zakuro_gpu::texture::{sample_texel, TextureFormat};

fn half(b: &[u8], pos: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        b.get(pos..)?.first_chunk::<2>().copied()?,
    ))
}
fn word(b: &[u8], pos: usize) -> Option<usize> {
    Some(u32::from_le_bytes(b.get(pos..)?.first_chunk::<4>().copied()?) as usize)
}

#[derive(Default)]
pub(super) struct Fonts {
    ready: bool,
    small: Face,
    text: Face,
    figures: Face,
}
impl Fonts {
    // Keep the existing align() layout boxes, including their inset, but
    // choose IV's UI strikes before falling back for unsupported characters.
    pub(super) fn label(
        &self,
        dst: &mut Pixmap,
        [x, y, w, h]: Box2,
        c: u32,
        px: f32,
        text: &str,
        align: f32,
    ) -> bool {
        let height = match px as i32 {
            0..=24 => (px * 0.86).round() as i32,
            25..=29 => 22,
            30..=37 => 30,
            _ => (px * 0.86).round() as i32,
        }
        .min(h);
        let face = if height <= 22 {
            &self.small
        } else {
            &self.text
        };
        let pad = 6.min(w / 6);
        face.paint(
            dst,
            [x + pad, y + (h - height) / 2, w - 2 * pad, height],
            c,
            text,
            align,
        )
    }
    pub(super) fn prepare(&mut self, t: &Title, pack: Option<&Pack>, codec: Option<&TextCodec>) {
        if self.ready {
            return;
        }
        self.ready = true;
        for (face, path) in [
            (&mut self.small, "font/rodin_12_12.bcfnt"),
            (&mut self.text, "font/rodin_14_14.bcfnt"),
        ] {
            *face = read(t, path)
                .and_then(|b| Face::rodin(&b, pack, codec))
                .unwrap_or_default();
        }
        self.figures = Face::digits(t, pack).unwrap_or_default();
    }
}
#[derive(Default)]
struct Face {
    h: i32,
    glyphs: HashMap<char, Glyph>,
}
struct Glyph {
    left: f32,
    advance: f32,
    width: i32,
    mask: Vec<u8>,
    scale: i32,
}
/// Space between neighbouring letters, in font pixels. Raise it to loosen text.
const LETTER_GAP: f32 = 1.2;

/// Where a glyph's ink starts and ends, in font pixels. Faint edge columns
/// count as partial pixels.
fn ink_edges(mask: &[u8], pitch: usize, scale: i32) -> Option<(f32, f32)> {
    let cover = |x: usize| mask.iter().skip(x).step_by(pitch).copied().max().unwrap_or(0);
    let first = (0..pitch).find(|&x| cover(x) > 0)?;
    let last = (0..pitch).rfind(|&x| cover(x) > 0)?;
    let start = (first + 1) as f32 - f32::from(cover(first)) / 255.0;
    let end = last as f32 + f32::from(cover(last)) / 255.0;
    Some((start / scale as f32, end / scale as f32))
}
fn alpha(img: &Pixmap, x: usize, y: usize, w: usize, h: usize, s: usize) -> Vec<u8> {
    let mut mask = Vec::with_capacity(w * h * s * s);
    for row in y * s..(y + h) * s {
        let a = 4 * (row * img.width() as usize + x * s);
        mask.extend(img.data()[a..a + 4 * w * s].chunks_exact(4).map(|p| p[3]));
    }
    mask
}
impl Face {
    fn rodin(d: &[u8], pack: Option<&Pack>, codec: Option<&TextCodec>) -> Option<Self> {
        if d.get(..4)? != b"CFNT" || d.get(20..24)? != b"FINF" || *d.get(35)? != 2 {
            return None;
        }
        let t = d.get(word(d, 36)?..)?.get(..24)?;
        let (cw, h) = (t[0] as usize, t[1] as usize);
        let (page, pages) = (word(t, 4)?, half(t, 8)? as usize);
        let (nx, ny, w, ht) = (
            half(t, 12)? as usize,
            half(t, 14)? as usize,
            half(t, 16)? as usize,
            half(t, 18)? as usize,
        );
        if half(t, 10)? != 8
            || !(1..=32).contains(&cw)
            || !(1..=32).contains(&h)
            || nx == 0
            || ny == 0
            || w > 2048
            || ht > 2048
            || w % 8 != 0
            || ht % 8 != 0
            || nx * (cw + 1) > w
            || ny * (h + 1) > ht
            || page != w * ht
        {
            return None;
        }
        let texture = d.get(word(t, 20)?..)?.get(..page.checked_mul(pages)?)?;
        let widths = d.get(word(d, 40)?..)?;
        let (first, last) = (half(widths, 0)?, half(widths, 2)?);
        let mut face = Face {
            h: h as i32,
            ..Self::default()
        };
        let mut next = word(d, 44)?;
        // Only materialize Japanese pages for translated game text.
        let end = if codec.is_some() { 0xeffc } else { 0x81fc };
        // One BCFNT may span many pages, with only a subset replaced.
        // Keep the original advances and bearings for mixed-resolution text.
        let mut sheets = HashMap::new();
        let mut load = |code: u16, id: u16| -> Option<()> {
            if id == 0xffff || !(first..=last).contains(&id) {
                return Some(());
            }
            let c = match code {
                0x20..=0x7e => code as u8 as char,
                0x8140..=0xeffc if code <= end => {
                    let buf = code.to_be_bytes();
                    let (v, bad) = encoding_rs::SHIFT_JIS.decode_without_bom_handling(&buf);
                    if bad {
                        return Some(());
                    }
                    let ch = v.chars().next()?;
                    codec.map_or(ch, |t| t.character(ch))
                }
                _ => return Some(()),
            };
            let meta = widths.get(8 + (id - first) as usize * 3..)?.get(..3)?;
            let (left, g, advance) = (meta[0] as i8, meta[1] as usize, meta[2]);
            if g > cw || advance == 0 || advance > 64 {
                return Some(());
            }
            let n = id as usize;
            let src = texture.get(n / (nx * ny) * page..)?.get(..page)?;
            let (x, y) = (1 + (cw + 1) * (n % nx), 1 + (h + 1) * (n / nx % ny));
            let sheet = sheets.entry(n / (nx * ny)).or_insert_with(|| {
                replacement(pack?, TextureFormat::A8, w as u32, ht as u32, src, 2)
            });
            let (mask, scale) = if let Some(img) = sheet {
                (
                    alpha(&img.pixels, x, y, g, h, img.scale as usize),
                    img.scale as i32,
                )
            } else {
                let mut mask = Vec::with_capacity(g * h);
                for v in y..y + h {
                    for u in x..x + g {
                        mask.push(
                            sample_texel(src, TextureFormat::A8, w as u32, u as u32, v as u32)[3],
                        );
                    }
                }
                (mask, 1)
            };
            // Rodin's whole-pixel widths look uneven when enlarged, so space
            // Latin letters by their visible ink instead.
            let ink = if c.is_ascii_alphabetic() {
                ink_edges(&mask, g * scale as usize, scale)
            } else {
                None
            };
            let (left, advance) = match ink {
                Some((start, end)) => (LETTER_GAP / 2.0 - start, end - start + LETTER_GAP),
                None => (f32::from(left), f32::from(advance)),
            };
            face.glyphs.entry(c).or_insert(Glyph {
                left,
                advance,
                width: g as i32,
                mask,
                scale,
            });
            Some(())
        };
        for _ in 0..128 {
            if next == 0 {
                break;
            }
            let map = d.get(next..)?;
            next = word(map, 8)?;
            let (a, b, kind) = (half(map, 0)?, half(map, 2)?, half(map, 4)?);
            match kind {
                0 | 1 => {
                    for code in a..=b.min(end) {
                        if code > 126 && code < 0x8140 {
                            continue;
                        }
                        let k = code - a;
                        let id = if kind == 0 {
                            half(map, 12)?.checked_add(k)?
                        } else {
                            half(map, 12 + 2 * k as usize)?
                        };
                        load(code, id)?;
                    }
                }
                2 => {
                    for i in 0..usize::from(half(map, 12)?) {
                        load(half(map, 14 + 4 * i)?, half(map, 16 + 4 * i)?)?;
                    }
                }
                _ => return None,
            }
        }
        face.glyphs.contains_key(&'A').then_some(face)
    }

    fn digits(t: &Title, pack: Option<&Pack>) -> Option<Self> {
        let meta = read(t, "tex/NUMBERFONT.ttd")?;
        if meta.get(..4)? != b"201\0" {
            return None;
        }
        let sheet = sheet_image(t, "NUMBERFONT", "number001", pack)?;
        let src = &sheet.pixels;
        let mut face = Face {
            h: 12,
            ..Self::default()
        };
        let first = word(&meta, 28)?;
        for (index, c) in "0123456789+-,×?/%:".chars().enumerate() {
            let p = meta.get(first + 20 * index..)?;
            let (x, y, w, h) = (
                half(p, 0)? as usize,
                half(p, 2)? as usize,
                half(p, 4)? as usize,
                half(p, 6)? as usize,
            );
            if !(1..=7).contains(&w)
                || h != 12
                || (x + w) * sheet.scale as usize > src.width() as usize
                || (y + h) * sheet.scale as usize > src.height() as usize
            {
                return None;
            }
            let mask = alpha(src, x, y, w, h, sheet.scale as usize);
            face.glyphs.insert(
                c,
                Glyph {
                    left: 0.0,
                    advance: w as f32,
                    width: w as i32,
                    mask,
                    scale: sheet.scale as i32,
                },
            );
        }
        Some(face)
    }
    fn span(&self, s: &str) -> Option<f32> {
        s.chars()
            .try_fold(0.0, |n, c| Some(n + self.glyphs.get(&c)?.advance))
    }
    fn paint(&self, dst: &mut Pixmap, [x, y, w, h]: Box2, color: u32, s: &str, align: f32) -> bool {
        let Some(width) = self.span(s) else {
            return false;
        };
        if w <= 0 || h <= 0 || width <= 0.0 || self.h == 0 {
            return true;
        }
        let scale = (h as f32 / self.h as f32).min(w as f32 / width);
        let stride = dst.width() as i32;
        let bottom = (y + h).min(dst.height() as i32);
        let pixels = dst.data_mut();
        let [_, r, g, b] = color.to_be_bytes();
        let mut cursor = x as f32 + (w as f32 - width * scale) * align.clamp(0., 1.);
        let top = y as f32 + (h as f32 - self.h as f32 * scale) * 0.5;
        for c in s.chars() {
            let gl = &self.glyphs[&c];
            let l = cursor + gl.left * scale;
            cursor += gl.advance * scale;
            if gl.width == 0 {
                continue;
            }
            let x0 = (l.round() as i32).max(0).max(x);
            let x1 = ((l + gl.width as f32 * scale).round() as i32)
                .min(stride)
                .min(x + w);
            let y0 = (top.round() as i32).max(0).max(y);
            let y1 = ((top + self.h as f32 * scale).round() as i32).min(bottom);
            if x0 >= x1 || y0 >= y1 {
                continue;
            }
            let sample_scale = scale / gl.scale as f32;
            let pitch = gl.width * gl.scale;
            let rows = self.h * gl.scale;
            let texel = |u: i32, v: i32| {
                let (u, v) = (u.clamp(0, pitch - 1), v.clamp(0, rows - 1));
                f32::from(gl.mask[(v * pitch + u) as usize])
            };
            for dy in y0..y1 {
                // Blend the four nearest texels to smooth uneven strokes.
                let v = (dy as f32 + 0.5 - top) / sample_scale - 0.5;
                let (iv, fv) = (v.floor() as i32, v - v.floor());
                let off = ((dy * stride + x0) * 4) as usize;
                for (dx, p) in (x0..x1).zip(pixels[off..].chunks_exact_mut(4)) {
                    let u = (dx as f32 + 0.5 - l) / sample_scale - 0.5;
                    let (iu, fu) = (u.floor() as i32, u - u.floor());
                    let upper = texel(iu, iv) * (1.0 - fu) + texel(iu + 1, iv) * fu;
                    let lower = texel(iu, iv + 1) * (1.0 - fu) + texel(iu + 1, iv + 1) * fu;
                    let a = (upper * (1.0 - fv) + lower * fv).round() as u16;
                    if a == 0 {
                        continue;
                    }
                    for (d, s) in p.iter_mut().zip([r, g, b, 255]) {
                        *d = ((u16::from(s) * a + u16::from(*d) * (255 - a) + 127) / 255) as u8;
                    }
                }
            }
        }
        true
    }
}

impl Ui {
    pub(super) fn iv_name(&mut self, b: Box2, c: u32, s: &str, align: f32) {
        if !self.iv_font.small.paint(&mut self.canvas, b, c, s, align) {
            self.fallback(b, c, b[3] as f32, s, align)
        }
    }
    pub(super) fn iv_number(&mut self, b: Box2, c: u32, s: &str, align: f32) {
        if !self.iv_font.figures.paint(&mut self.canvas, b, c, s, align) {
            self.iv_name(b, c, s, align)
        }
    }
    pub(super) fn iv_text(&mut self, b: Box2, c: u32, s: &str, align: f32) {
        let translated = self
            .strings
            .as_ref()
            .filter(|_| self.translate || s.contains('\x1f'))
            .map(|t| t.get(crate::i18n::binding(s)).into_owned());
        let s = translated.as_deref().unwrap_or(s);
        if !self.iv_font.text.paint(&mut self.canvas, b, c, s, align) {
            self.fallback(b, c, b[3] as f32, s, align)
        }
    }
}

impl Fonts {
    pub(super) fn text_width(&self, s: &str, height: i32) -> Option<i32> {
        let width = self.text.span(s)?;
        (self.text.h > 0).then(|| (width * height as f32 / self.text.h as f32).ceil() as i32)
    }
}
