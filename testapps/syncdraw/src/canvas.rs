//! The grid of pixels, and everything that can be drawn on it.

pub const SIZE: i32 = 256;
/// Pixels are indexes into this: background, text, then the colours people get.
/// Those are 45° apart in OKLCH, all with lightness 0.72 and the most chroma that sRGB allows.
pub const PALETTE: [&str; 2 + COLORS] = [
    "#000000", "#ffffff", "#ff6c8b", "#f68000", "#bba500", "#00c737", "#00bdb6", "#00b2f6", "#9398ff", "#f350ff",
];
pub const COLORS: usize = 8;
/// The background, so drawing with it erases.
pub const BLACK: u8 = 0;
const WHITE: u8 = 1;
pub const FIRST_COLOR: u8 = 2;

const TEXT: &str = "[plz draw]";
/// Font pixels are this many canvas pixels wide, like the 3 × 3 brush.
const TEXT_SCALE: i32 = 3;
const GLYPH: (i32, i32) = (5, 9);

fn glyph(c: char) -> [&'static str; GLYPH.1 as usize] {
    match c {
        '[' => ["..###", "..#..", "..#..", "..#..", "..#..", "..#..", "..#..", "..#..", "..###"],
        ']' => ["###..", "..#..", "..#..", "..#..", "..#..", "..#..", "..#..", "..#..", "###.."],
        'p' => [".....", ".....", "####.", "#...#", "#...#", "#...#", "####.", "#....", "#...."],
        'l' => [".##..", "..#..", "..#..", "..#..", "..#..", "..#..", ".###.", ".....", "....."],
        'z' => [".....", ".....", "#####", "...#.", "..#..", ".#...", "#####", ".....", "....."],
        'd' => ["....#", "....#", ".####", "#...#", "#...#", "#...#", ".####", ".....", "....."],
        'r' => [".....", ".....", "#.##.", "##..#", "#....", "#....", "#....", ".....", "....."],
        'a' => [".....", ".....", ".###.", "....#", ".####", "#...#", ".####", ".....", "....."],
        'w' => [".....", ".....", "#...#", "#...#", "#.#.#", "#.#.#", ".#.#.", ".....", "....."],
        _ => ["....."; GLYPH.1 as usize],
    }
}

pub struct Canvas {
    cells: Vec<u8>,
}

impl Canvas {
    pub fn new() -> Self {
        let mut c = Canvas { cells: vec![BLACK; (SIZE * SIZE) as usize] };
        let advance = GLYPH.0 + 1;
        let width = (TEXT.len() as i32 * advance - 1) * TEXT_SCALE;
        let (left, top) = ((SIZE - width) / 2, (SIZE - GLYPH.1 * TEXT_SCALE) / 2);
        for (i, ch) in TEXT.chars().enumerate() {
            for (y, row) in glyph(ch).iter().enumerate() {
                for (x, _) in row.bytes().enumerate().filter(|(_, b)| *b == b'#') {
                    let x = left + (i as i32 * advance + x as i32) * TEXT_SCALE;
                    let y = top + y as i32 * TEXT_SCALE;
                    c.fill((x, y), TEXT_SCALE, WHITE, &mut Vec::new());
                }
            }
        }
        c
    }

    /// Sets a square, leaving out what is beyond the edges. Adds the pixels that changed to `changed`.
    fn fill(&mut self, (left, top): (i32, i32), side: i32, color: u8, changed: &mut Vec<usize>) {
        for y in top.max(0)..(top + side).min(SIZE) {
            for x in left.max(0)..(left + side).min(SIZE) {
                let i = (y * SIZE + x) as usize;
                if self.cells[i] != color {
                    self.cells[i] = color;
                    changed.push(i);
                }
            }
        }
    }

    /// Draws with a 3 × 3 brush, and returns the pixels that changed. The ends may be off the canvas,
    /// so that strokes can leave it, but only by so much that a line is never a lot of work.
    pub fn line(&mut self, from: (i32, i32), to: (i32, i32), color: u8) -> Vec<usize> {
        let limit = |(x, y): (i32, i32)| (x.clamp(-SIZE, 2 * SIZE), y.clamp(-SIZE, 2 * SIZE));
        let ((x0, y0), (x1, y1)) = (limit(from), limit(to));
        let steps = (x1 - x0).abs().max((y1 - y0).abs());
        let at = |a: i32, b: i32, i: i32| a + ((b - a) as f32 * i as f32 / steps.max(1) as f32).round() as i32;
        let mut changed = Vec::new();
        for i in 0..=steps {
            self.fill((at(x0, x1, i) - 1, at(y0, y1, i) - 1), 3, color, &mut changed);
        }
        changed
    }

    /// One digit per pixel, row by row.
    pub fn text(&self) -> String {
        self.cells.iter().map(|c| char::from(b'0' + c)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(x: i32, y: i32) -> usize {
        (y * SIZE + x) as usize
    }

    #[test]
    fn fast_strokes_have_no_gaps() {
        for (from, to) in [((10, 10), (200, 47)), ((200, 250), (190, 3)), ((5, 5), (90, 90))] {
            let mut c = Canvas::new();
            c.line(from, to, 5);
            let drawn: Vec<(i32, i32)> =
                (0..SIZE * SIZE).filter(|i| c.cells[*i as usize] == 5).map(|i| (i % SIZE, i / SIZE)).collect();
            // Flood fill from the start has to get everywhere, including the end
            let mut reached = vec![from];
            let mut next = 0;
            while next < reached.len() {
                let (x, y) = reached[next];
                next += 1;
                for n in [(x + 1, y), (x - 1, y), (x, y + 1), (x, y - 1)] {
                    if drawn.contains(&n) && !reached.contains(&n) {
                        reached.push(n);
                    }
                }
            }
            assert_eq!(reached.len(), drawn.len());
            assert!(reached.contains(&to));
        }
    }

    #[test]
    fn only_changes_are_reported() {
        let mut c = Canvas::new();
        assert_eq!(c.line((10, 10), (10, 10), 3).len(), 9);
        assert!(c.line((10, 10), (10, 10), 3).is_empty());
        assert_eq!(c.line((11, 10), (11, 10), 3), [index(12, 9), index(12, 10), index(12, 11)]);
    }

    #[test]
    fn lines_are_cut_off_at_the_edges() {
        let mut c = Canvas::new();
        assert_eq!(c.line((0, 0), (0, 0), 3), [index(0, 0), index(1, 0), index(0, 1), index(1, 1)]);
        assert!(c.line((-5, 20), (-5, 90), 3).is_empty());
        // Leaves on the right without wrapping around to the next row
        let changed = c.line((250, 50), (300, 50), 3);
        assert!(changed.contains(&index(255, 50)) && changed.iter().all(|i| *i as i32 % SIZE >= 249));
        c.line((i32::MIN, i32::MIN), (i32::MAX, i32::MAX), 3);
        assert_eq!(c.cells.len(), (SIZE * SIZE) as usize);
    }

    #[test]
    fn text_is_white_and_centred() {
        let c = Canvas::new();
        assert!(c.cells.iter().all(|c| [BLACK, WHITE].contains(c)));
        let ink: Vec<i32> = (0..SIZE * SIZE).filter(|i| c.cells[*i as usize] == WHITE).collect();
        for positions in [ink.iter().map(|i| i % SIZE).collect::<Vec<_>>(), ink.iter().map(|i| i / SIZE).collect()] {
            let (before, after) = (positions.iter().min().unwrap(), SIZE - 1 - positions.iter().max().unwrap());
            assert!((before - after).abs() <= 1, "{before} before, {after} after");
        }
    }

    /// Lightness and hue in OKLCH.
    fn oklch(hex: &str) -> (f64, f64) {
        let [r, g, b] = [1, 3, 5].map(|i| {
            let v = u8::from_str_radix(&hex[i..i + 2], 16).unwrap() as f64 / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        });
        let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
        let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
        let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
        let a = 1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s;
        let b = 0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s;
        (0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s, b.atan2(a).to_degrees().rem_euclid(360.0))
    }

    #[test]
    fn colors_are_evenly_spaced_and_equally_light() {
        for (i, hex) in PALETTE[FIRST_COLOR as usize..].iter().enumerate() {
            let (lightness, hue) = oklch(hex);
            assert!((lightness - 0.72).abs() < 0.005, "{hex} has lightness {lightness}");
            assert!((hue - (10.0 + 45.0 * i as f64)).abs() < 1.0, "{hex} has hue {hue}");
        }
    }
}
