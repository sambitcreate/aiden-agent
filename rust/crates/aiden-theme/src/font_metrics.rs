//! The UI font's vertical metrics, for the few layouts whose React size comes from the font
//! itself rather than a design token (master plan 5.7: Linux goldens with a pinned test font).
//!
//! Chromium sizes an inline-block (a `<textarea>` in a block parent) by its line box: the box
//! sits on the baseline and the line's strut adds the font's descent plus half the leading below
//! it. That depends on the face. The app's UI font is the macOS system font, whose value was
//! measured from the Electron references; a golden run with a pinned test font (the Linux
//! container's Liberation Sans) pins that face's metrics here, on the rendering thread, so the
//! views compute what Linux Chromium computes for the same face.

use std::cell::Cell;

/// Space a `<textarea>` leaves under itself in a 21 px line box with the macOS system font
/// (measured from the macOS Electron references at UI size 14).
pub const SYSTEM_FONT_INLINE_BLOCK_DESCENT: f32 = 5.0;

/// The macOS system UI face (`SFNS.ttf`, `hhea`): units per em, ascent, descent.
pub const SYSTEM_FONT_METRICS: FontMetrics = FontMetrics { units_per_em: 2048, ascent: 1980, descent: 432 };

/// Vertical metrics of a pinned UI face, in font units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FontMetrics {
    /// `head.unitsPerEm`.
    pub units_per_em: u16,
    /// Ascent above the baseline (positive).
    pub ascent: i32,
    /// Descent below the baseline (positive).
    pub descent: i32,
}

impl FontMetrics {
    /// Reads the metrics Chromium's Linux font stack (Skia over FreeType) uses: `hhea`
    /// ascender/descender, or the `OS/2` typographic pair when `fsSelection` sets
    /// `USE_TYPO_METRICS`. `None` for anything that is not a single sfnt face.
    #[must_use]
    pub fn from_font_bytes(bytes: &[u8]) -> Option<Self> {
        let tables = sfnt_tables(bytes)?;
        let find = |tag: &[u8; 4]| tables.iter().find(|(t, _)| t == tag).map(|(_, data)| *data);
        let head = find(b"head")?;
        let hhea = find(b"hhea")?;
        let units_per_em = be_u16(head, 18)?;
        let mut ascent = i32::from(be_i16(hhea, 4)?);
        let mut descent = -i32::from(be_i16(hhea, 6)?);
        if let Some(os2) = find(b"OS/2")
            && be_u16(os2, 62).is_some_and(|selection| selection & (1 << 7) != 0)
        {
            ascent = i32::from(be_i16(os2, 68)?);
            descent = -i32::from(be_i16(os2, 70)?);
        }
        (units_per_em > 0).then_some(Self { units_per_em, ascent, descent })
    }

    /// The space Linux Chromium leaves under an inline-block sitting on the baseline of a line
    /// box of `line_height` px with this face at `font_size` px: ascent and descent rounded to
    /// whole pixels (a descent rounded down borrows one pixel from the ascent, Chromium's
    /// `AscentDescentWithHacks` on Linux), then the descent plus the larger half of the leading.
    #[must_use]
    pub fn inline_block_descent(&self, font_size: f32, line_height: f32) -> f32 {
        let scale = font_size / f32::from(self.units_per_em);
        let exact_ascent = self.ascent as f32 * scale;
        let exact_descent = self.descent as f32 * scale;
        let mut ascent = (exact_ascent + 0.5).floor();
        let mut descent = (exact_descent + 0.5).floor();
        if descent < exact_descent && ascent >= 1.0 {
            descent += 1.0;
            ascent -= 1.0;
        }
        let leading = line_height - ascent - descent;
        descent + (leading / 2.0).ceil()
    }
}

thread_local! {
    static PINNED: Cell<Option<FontMetrics>> = const { Cell::new(None) };
}

/// Pins (or with `None` releases) the UI face's metrics for this thread, as the golden harness
/// does when it registers a pinned test font.
pub fn pin_ui_font(metrics: Option<FontMetrics>) {
    PINNED.with(|pinned| pinned.set(metrics));
}

/// The pinned UI face on this thread, if any (`None`: the system font).
#[must_use]
pub fn pinned_ui_font() -> Option<FontMetrics> {
    PINNED.with(Cell::get)
}

/// The space under an inline-block in a `line_height` line box of the UI font at `font_size`:
/// the pinned face's Chromium value, else the system font's measured one.
#[must_use]
pub fn inline_block_descent(font_size: f32, line_height: f32) -> f32 {
    pinned_ui_font().map_or(SYSTEM_FONT_INLINE_BLOCK_DESCENT, |m| m.inline_block_descent(font_size, line_height))
}

/// Where the baseline sits below the top of a `line-height: 1` (`leading-none`) box of the UI
/// font at `font_size`: half the (negative) leading plus the ascent, `size · (1 + a − d) / 2`.
/// An `inline-flex` box's baseline is its first line's, so this places an initial tile on the
/// line it sits in.
#[must_use]
pub fn leading_none_baseline(font_size: f32) -> f32 {
    let m = pinned_ui_font().unwrap_or(SYSTEM_FONT_METRICS);
    let em = f32::from(m.units_per_em);
    font_size * (1.0 + m.ascent as f32 / em - m.descent as f32 / em) / 2.0
}

fn be_u16(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*data.get(at)?, *data.get(at + 1)?]))
}

fn be_i16(data: &[u8], at: usize) -> Option<i16> {
    be_u16(data, at).map(|v| v as i16)
}

fn be_u32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes([*data.get(at)?, *data.get(at + 1)?, *data.get(at + 2)?, *data.get(at + 3)?]))
}

/// The table directory of a TrueType/OpenType face: `(tag, data)` pairs.
fn sfnt_tables(bytes: &[u8]) -> Option<Vec<([u8; 4], &[u8])>> {
    let version = be_u32(bytes, 0)?;
    if version != 0x0001_0000 && version != u32::from_be_bytes(*b"OTTO") && version != u32::from_be_bytes(*b"true") {
        return None;
    }
    let count = usize::from(be_u16(bytes, 4)?);
    (0..count)
        .map(|i| {
            let record = 12 + 16 * i;
            let tag: [u8; 4] = bytes.get(record..record + 4)?.try_into().ok()?;
            let offset = usize::try_from(be_u32(bytes, record + 8)?).ok()?;
            let length = usize::try_from(be_u32(bytes, record + 12)?).ok()?;
            Some((tag, bytes.get(offset..offset.checked_add(length)?)?))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIBERATION_SANS: FontMetrics = FontMetrics { units_per_em: 2048, ascent: 1854, descent: 434 };
    const LIBERATION_MONO: FontMetrics = FontMetrics { units_per_em: 2048, ascent: 1705, descent: 615 };

    /// Rows measured in the Linux golden container's Chromium (Playwright 1.62.1): a 64 px
    /// `display: inline-block` box in a block of the given font, size and line height; the value
    /// is the block's height minus 64.
    #[test]
    fn inline_block_descent_matches_linux_chromium() {
        let rows: [(FontMetrics, f32, f32, f32); 12] = [
            (LIBERATION_SANS, 14.0, 21.0, 6.0),
            (LIBERATION_SANS, 14.0, 20.0, 5.0),
            (LIBERATION_SANS, 13.0, 20.0, 6.0),
            (LIBERATION_SANS, 11.0, 21.0, 8.0),
            (LIBERATION_SANS, 15.0, 21.0, 6.0),
            (LIBERATION_SANS, 16.0, 16.0, 4.0),
            (LIBERATION_SANS, 18.0, 15.0, 2.0),
            (LIBERATION_MONO, 11.0, 15.0, 6.0),
            (LIBERATION_MONO, 14.0, 21.0, 8.0),
            (LIBERATION_MONO, 18.0, 28.0, 10.0),
            (LIBERATION_MONO, 12.0, 18.0, 6.0),
            (LIBERATION_MONO, 16.0, 24.0, 8.0),
        ];
        for (metrics, size, line, want) in rows {
            assert_eq!(metrics.inline_block_descent(size, line), want, "{metrics:?} {size}/{line}");
        }
    }

    #[test]
    fn the_system_font_keeps_its_measured_values_until_a_face_is_pinned() {
        pin_ui_font(None);
        assert_eq!(inline_block_descent(14.0, 21.0), SYSTEM_FONT_INLINE_BLOCK_DESCENT);
        pin_ui_font(Some(LIBERATION_SANS));
        assert_eq!(inline_block_descent(14.0, 21.0), 6.0);
        assert_eq!(pinned_ui_font(), Some(LIBERATION_SANS));
        pin_ui_font(None);
        assert_eq!(inline_block_descent(14.0, 21.0), SYSTEM_FONT_INLINE_BLOCK_DESCENT);
    }

    #[test]
    fn reads_hhea_or_typo_metrics_from_a_face() {
        // A minimal sfnt with head, hhea and OS/2; USE_TYPO_METRICS off, then on.
        fn face(use_typo: bool) -> Vec<u8> {
            let mut head = vec![0u8; 54];
            head[18..20].copy_from_slice(&1000u16.to_be_bytes());
            let mut hhea = vec![0u8; 36];
            hhea[4..6].copy_from_slice(&900i16.to_be_bytes());
            hhea[6..8].copy_from_slice(&(-250i16).to_be_bytes());
            let mut os2 = vec![0u8; 96];
            os2[62..64].copy_from_slice(&(if use_typo { 1u16 << 7 } else { 0 }).to_be_bytes());
            os2[68..70].copy_from_slice(&800i16.to_be_bytes());
            os2[70..72].copy_from_slice(&(-200i16).to_be_bytes());
            let tables: [(&[u8; 4], Vec<u8>); 3] = [(b"OS/2", os2), (b"head", head), (b"hhea", hhea)];
            let mut out = Vec::new();
            out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
            out.extend_from_slice(&3u16.to_be_bytes());
            out.extend_from_slice(&[0u8; 6]);
            let mut offset = 12 + 16 * tables.len();
            let mut body = Vec::new();
            for (tag, data) in &tables {
                out.extend_from_slice(*tag);
                out.extend_from_slice(&0u32.to_be_bytes());
                out.extend_from_slice(&u32::try_from(offset).unwrap().to_be_bytes());
                out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
                body.extend_from_slice(data);
                offset += data.len();
            }
            out.extend(body);
            out
        }
        assert_eq!(
            FontMetrics::from_font_bytes(&face(false)),
            Some(FontMetrics { units_per_em: 1000, ascent: 900, descent: 250 })
        );
        assert_eq!(
            FontMetrics::from_font_bytes(&face(true)),
            Some(FontMetrics { units_per_em: 1000, ascent: 800, descent: 200 })
        );
        assert_eq!(FontMetrics::from_font_bytes(b"not a font"), None);
    }
}
