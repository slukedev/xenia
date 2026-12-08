//! QR codes for contact links: encoded here (byte mode, medium error correction, versions 1 to
//! 15) and drawn on a canvas, dark modules on a light plate in both appearances so every
//! scanner reads them.

use nsh_core::prelude::*;

use crate::theme::{RadiusRole, Role, color, corner};

/// A QR code's modules, `true` for dark, row by row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrMatrix {
    size: usize,
    modules: Vec<bool>,
}

impl QrMatrix {
    /// Modules per side.
    pub fn size(&self) -> usize {
        self.size
    }

    /// Whether the module at column `x`, row `y` is dark.
    pub fn dark(&self, x: usize, y: usize) -> bool {
        self.modules[y * self.size + x]
    }
}

const MAX_VERSION: usize = 15;
/// Error correction codewords per block at level M, by version.
const ECC_PER_BLOCK: [usize; MAX_VERSION + 1] = [0, 10, 16, 26, 18, 24, 16, 18, 22, 22, 26, 30, 22, 22, 24, 24];
/// Error correction blocks at level M, by version.
const BLOCKS: [usize; MAX_VERSION + 1] = [0, 1, 1, 1, 2, 2, 4, 4, 4, 5, 5, 5, 8, 9, 9, 10];
/// Level M's format bits.
const FORMAT_LEVEL_M: u32 = 0;

/// Encodes `data` in the smallest version that holds it, or `None` when it is too long.
pub fn encode(data: &[u8]) -> Option<QrMatrix> {
    let version = (1..=MAX_VERSION).find(|&v| {
        let count_bits = if v < 10 { 8 } else { 16 };
        data.len() < (1 << count_bits) && 4 + count_bits + data.len() * 8 <= data_codewords(v) * 8
    })?;
    let codewords = with_error_correction(version, &data_bits(version, data));
    let mut code = Builder::new(version);
    code.draw_function_patterns();
    code.draw_codewords(&codewords);
    let mask = (0..8)
        .min_by_key(|&mask| {
            code.apply_mask(mask);
            code.draw_format(mask);
            let penalty = code.penalty();
            code.apply_mask(mask);
            penalty
        })
        .unwrap_or(0);
    code.apply_mask(mask);
    code.draw_format(mask);
    Some(QrMatrix { size: code.size, modules: code.modules })
}

fn raw_modules(version: usize) -> usize {
    let mut result = (16 * version + 128) * version + 64;
    if version >= 2 {
        let align = version / 7 + 2;
        result -= (25 * align - 10) * align - 55;
        if version >= 7 {
            result -= 36;
        }
    }
    result
}

fn data_codewords(version: usize) -> usize {
    raw_modules(version) / 8 - ECC_PER_BLOCK[version] * BLOCKS[version]
}

/// Mode, count, bytes, terminator and padding, as codewords.
fn data_bits(version: usize, data: &[u8]) -> Vec<u8> {
    let mut bits: Vec<bool> = Vec::new();
    let mut push = |value: u32, count: usize| {
        for i in (0..count).rev() {
            bits.push((value >> i) & 1 == 1);
        }
    };
    push(0b0100, 4);
    push(data.len() as u32, if version < 10 { 8 } else { 16 });
    for &byte in data {
        push(u32::from(byte), 8);
    }
    let capacity = data_codewords(version) * 8;
    let terminator = (capacity - bits.len()).min(4);
    bits.extend(std::iter::repeat_n(false, terminator));
    bits.extend(std::iter::repeat_n(false, (8 - bits.len() % 8) % 8));
    let mut bytes: Vec<u8> =
        bits.chunks(8).map(|chunk| chunk.iter().fold(0u8, |acc, &bit| (acc << 1) | u8::from(bit))).collect();
    for pad in [0xEC, 0x11].into_iter().cycle() {
        if bytes.len() >= data_codewords(version) {
            break;
        }
        bytes.push(pad);
    }
    bytes
}

fn gf_multiply(x: u8, y: u8) -> u8 {
    let mut z: u16 = 0;
    for i in (0..8).rev() {
        z = (z << 1) ^ ((z >> 7) * 0x11D);
        z ^= u16::from((y >> i) & 1) * u16::from(x);
    }
    (z & 0xFF) as u8
}

fn rs_divisor(degree: usize) -> Vec<u8> {
    let mut result = vec![0u8; degree];
    result[degree - 1] = 1;
    let mut root: u8 = 1;
    for _ in 0..degree {
        for j in 0..degree {
            result[j] = gf_multiply(result[j], root);
            if j + 1 < degree {
                result[j] ^= result[j + 1];
            }
        }
        root = gf_multiply(root, 0x02);
    }
    result
}

fn rs_remainder(data: &[u8], divisor: &[u8]) -> Vec<u8> {
    let mut result = vec![0u8; divisor.len()];
    for &byte in data {
        let factor = byte ^ result[0];
        result.remove(0);
        result.push(0);
        for (slot, &coefficient) in result.iter_mut().zip(divisor) {
            *slot ^= gf_multiply(coefficient, factor);
        }
    }
    result
}

/// The data split into blocks, each with its error correction, interleaved.
fn with_error_correction(version: usize, data: &[u8]) -> Vec<u8> {
    let blocks = BLOCKS[version];
    let ecc = ECC_PER_BLOCK[version];
    let raw = raw_modules(version) / 8;
    let short_blocks = blocks - raw % blocks;
    let short_len = raw / blocks;
    let divisor = rs_divisor(ecc);
    let mut split = Vec::with_capacity(blocks);
    let mut at = 0;
    for i in 0..blocks {
        let len = short_len - ecc + usize::from(i >= short_blocks);
        let mut block = data[at..at + len].to_vec();
        at += len;
        let correction = rs_remainder(&block, &divisor);
        if i < short_blocks {
            block.push(0);
        }
        block.extend(correction);
        split.push(block);
    }
    let mut result = Vec::with_capacity(raw);
    for i in 0..split[0].len() {
        for (j, block) in split.iter().enumerate() {
            if i != short_len - ecc || j >= short_blocks {
                result.push(block[i]);
            }
        }
    }
    result
}

struct Builder {
    version: usize,
    size: usize,
    modules: Vec<bool>,
    function: Vec<bool>,
}

impl Builder {
    fn new(version: usize) -> Self {
        let size = version * 4 + 17;
        Self { version, size, modules: vec![false; size * size], function: vec![false; size * size] }
    }

    fn set_function(&mut self, x: usize, y: usize, dark: bool) {
        self.modules[y * self.size + x] = dark;
        self.function[y * self.size + x] = true;
    }

    fn draw_function_patterns(&mut self) {
        for i in 0..self.size {
            self.set_function(6, i, i % 2 == 0);
            self.set_function(i, 6, i % 2 == 0);
        }
        let far = self.size - 4;
        for (x, y) in [(3, 3), (far, 3), (3, far)] {
            self.draw_finder(x, y);
        }
        let positions = self.alignment_positions();
        let last = positions.len().saturating_sub(1);
        for (i, &px) in positions.iter().enumerate() {
            for (j, &py) in positions.iter().enumerate() {
                let corner = (i == 0 && j == 0) || (i == 0 && j == last) || (i == last && j == 0);
                if !corner {
                    self.draw_alignment(px, py);
                }
            }
        }
        self.draw_format(0);
        self.draw_version();
    }

    fn draw_finder(&mut self, x: usize, y: usize) {
        for dy in -4i32..=4 {
            for dx in -4i32..=4 {
                let distance = dx.abs().max(dy.abs());
                let (xx, yy) = (x as i32 + dx, y as i32 + dy);
                if (0..self.size as i32).contains(&xx) && (0..self.size as i32).contains(&yy) {
                    self.set_function(xx as usize, yy as usize, distance != 2 && distance != 4);
                }
            }
        }
    }

    fn draw_alignment(&mut self, x: usize, y: usize) {
        for dy in -2i32..=2 {
            for dx in -2i32..=2 {
                let dark = dx.abs().max(dy.abs()) != 1;
                self.set_function((x as i32 + dx) as usize, (y as i32 + dy) as usize, dark);
            }
        }
    }

    fn alignment_positions(&self) -> Vec<usize> {
        if self.version == 1 {
            return Vec::new();
        }
        let count = self.version / 7 + 2;
        let step = (self.version * 4 + count * 2 + 1) / (count * 2 - 2) * 2;
        let mut result: Vec<usize> = (0..count - 1).map(|i| self.size - 7 - i * step).collect();
        result.push(6);
        result.reverse();
        result
    }

    fn draw_format(&mut self, mask: u32) {
        let data = (FORMAT_LEVEL_M << 3) | mask;
        let mut rem = data;
        for _ in 0..10 {
            rem = (rem << 1) ^ ((rem >> 9) * 0x537);
        }
        let bits = ((data << 10) | rem) ^ 0x5412;
        let bit = |i: u32| (bits >> i) & 1 == 1;
        for i in 0..=5 {
            self.set_function(8, i as usize, bit(i));
        }
        self.set_function(8, 7, bit(6));
        self.set_function(8, 8, bit(7));
        self.set_function(7, 8, bit(8));
        for i in 9..15 {
            self.set_function(14 - i as usize, 8, bit(i));
        }
        let size = self.size;
        for i in 0..8 {
            self.set_function(size - 1 - i as usize, 8, bit(i));
        }
        for i in 8..15 {
            self.set_function(8, size - 15 + i as usize, bit(i));
        }
        self.set_function(8, size - 8, true);
    }

    fn draw_version(&mut self) {
        if self.version < 7 {
            return;
        }
        let mut rem = self.version as u32;
        for _ in 0..12 {
            rem = (rem << 1) ^ ((rem >> 11) * 0x1F25);
        }
        let bits = ((self.version as u32) << 12) | rem;
        for i in 0..18 {
            let dark = (bits >> i) & 1 == 1;
            let a = self.size - 11 + i as usize % 3;
            let b = i as usize / 3;
            self.set_function(a, b, dark);
            self.set_function(b, a, dark);
        }
    }

    fn draw_codewords(&mut self, data: &[u8]) {
        let total = data.len() * 8;
        let mut i = 0;
        let mut right = self.size as i32 - 1;
        while right >= 1 {
            if right == 6 {
                right = 5;
            }
            for vertical in 0..self.size {
                for j in 0..2 {
                    let x = (right - j) as usize;
                    let upward = (right + 1) & 2 == 0;
                    let y = if upward { self.size - 1 - vertical } else { vertical };
                    if !self.function[y * self.size + x] && i < total {
                        self.modules[y * self.size + x] = (data[i >> 3] >> (7 - (i & 7))) & 1 == 1;
                        i += 1;
                    }
                }
            }
            right -= 2;
        }
    }

    fn apply_mask(&mut self, mask: u32) {
        for y in 0..self.size {
            for x in 0..self.size {
                let invert = match mask {
                    0 => (x + y) % 2 == 0,
                    1 => y % 2 == 0,
                    2 => x % 3 == 0,
                    3 => (x + y) % 3 == 0,
                    4 => (x / 3 + y / 2) % 2 == 0,
                    5 => x * y % 2 + x * y % 3 == 0,
                    6 => (x * y % 2 + x * y % 3) % 2 == 0,
                    _ => ((x + y) % 2 + x * y % 3) % 2 == 0,
                };
                let at = y * self.size + x;
                self.modules[at] ^= invert && !self.function[at];
            }
        }
    }

    fn penalty(&self) -> usize {
        let n = self.size;
        let at = |x: usize, y: usize| self.modules[y * n + x];
        let mut penalty = 0;
        for horizontal in [true, false] {
            for a in 0..n {
                let line: Vec<bool> = (0..n).map(|b| if horizontal { at(b, a) } else { at(a, b) }).collect();
                let mut run = 1;
                for b in 1..=n {
                    if b < n && line[b] == line[b - 1] {
                        run += 1;
                    } else {
                        if run >= 5 {
                            penalty += 3 + (run - 5);
                        }
                        run = 1;
                    }
                }
                const FINDER: [bool; 11] = [true, false, true, true, true, false, true, false, false, false, false];
                for start in 0..n.saturating_sub(10) {
                    let window = &line[start..start + 11];
                    if window == FINDER || window.iter().rev().eq(FINDER.iter()) {
                        penalty += 40;
                    }
                }
            }
        }
        for y in 0..n - 1 {
            for x in 0..n - 1 {
                let c = at(x, y);
                if c == at(x + 1, y) && c == at(x, y + 1) && c == at(x + 1, y + 1) {
                    penalty += 3;
                }
            }
        }
        let dark = self.modules.iter().filter(|&&m| m).count();
        let total = n * n;
        let k = (dark * 20).abs_diff(total * 10).div_ceil(total).saturating_sub(1);
        penalty + k * 10
    }
}

/// `link` as a QR code `side` points wide, with the quiet zone scanners need. `label` names it
/// for screen readers. Draws nothing when the link is too long to encode.
pub fn qr_code(link: &str, side: f32, label: impl Into<SharedString>) -> impl IntoElement {
    let matrix = encode(link.as_bytes());
    let quiet = 4.0;
    let modules = matrix.as_ref().map_or(1, QrMatrix::size) as f32 + quiet * 2.0;
    let unit = side / modules;
    view()
        .size(px(side))
        .rounded(corner(RadiusRole::Card))
        .overflow_hidden()
        .bg(|| AdaptiveColor::from(color(Role::Background).light))
        .role(AccessibilityRole::Image)
        .label(label.into())
        .child(matrix.map(|matrix| {
            canvas(move || {
                let ink = color(Role::Foreground).light;
                let mut painter = Painter::new().fill_color(ink);
                for y in 0..matrix.size() {
                    let mut x = 0;
                    while x < matrix.size() {
                        if !matrix.dark(x, y) {
                            x += 1;
                            continue;
                        }
                        let start = x;
                        while x < matrix.size() && matrix.dark(x, y) {
                            x += 1;
                        }
                        painter = painter.fill_rect(
                            (start as f32 + quiet) * unit,
                            (y as f32 + quiet) * unit,
                            (x - start) as f32 * unit,
                            unit + 0.02,
                        );
                    }
                }
                painter
            })
            .size(px(side))
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_smallest_version_that_fits() {
        assert_eq!(encode(b"xmpp:luke@example.org").map(|m| m.size()), Some(25));
        assert_eq!(encode(&[b'a'; 200]).map(|m| m.size()), Some(57));
        assert!(encode(&[b'a'; 2000]).is_none());
    }

    #[test]
    fn finder_patterns_sit_in_three_corners() {
        let code = encode(b"https://matrix.to/#/@luke:example.org").expect("fits");
        let n = code.size();
        for (x, y) in [(0, 0), (n - 7, 0), (0, n - 7)] {
            assert!(code.dark(x, y) && code.dark(x + 6, y + 6) && !code.dark(x + 1, y + 1) && code.dark(x + 3, y + 3));
        }
        assert!(code.dark(8, n - 8), "the dark module");
    }

    #[test]
    fn reed_solomon_matches_the_standard_example() {
        // ISO/IEC 18004 annex: "01234567" at 1-M.
        let data = [0x10, 0x20, 0x0C, 0x56, 0x61, 0x80, 0xEC, 0x11, 0xEC, 0x11, 0xEC, 0x11, 0xEC, 0x11, 0xEC, 0x11];
        let ecc = rs_remainder(&data, &rs_divisor(10));
        assert_eq!(ecc, [0xA5, 0x24, 0xD4, 0xC1, 0xED, 0x36, 0xC7, 0x87, 0x2C, 0x55]);
    }
}
