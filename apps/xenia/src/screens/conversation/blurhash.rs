//! BlurHash (blurha.sh): a photo's colors in a few dozen characters, sent with it, drawn as a soft
//! placeholder until the photo arrives. A port of the Apple app's decoder; run it on a worker.

const ALPHABET: &[u8; 83] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz#$%*+,-.:;=?@[]^_{|}~";

/// The longest hash read: 9 by 9 components.
const MAX_LEN: usize = 4 + 2 * 81;

fn decode83(chars: &[u8]) -> Option<u32> {
    chars.iter().try_fold(0_u32, |value, c| {
        let digit = ALPHABET.iter().position(|a| a == c)? as u32;
        Some(value * 83 + digit)
    })
}

fn linear(value: u32) -> f32 {
    let v = value as f32 / 255.0;
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

fn srgb(value: f32) -> u8 {
    let v = value.clamp(0.0, 1.0);
    let s = if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
    (s * 255.0 + 0.5) as u8
}

fn signed_pow(value: f32, exp: f32) -> f32 {
    value.abs().powf(exp).copysign(value)
}

/// `width` by `height` straight RGBA pixels of `hash`, to be stretched over the photo's place;
/// `None` for a malformed hash.
pub fn decode(hash: &str, width: u32, height: u32) -> Option<(u32, u32, Vec<u8>)> {
    let chars = hash.as_bytes();
    if chars.len() < 6 || chars.len() > MAX_LEN || width == 0 || height == 0 || width > 64 || height > 64 {
        return None;
    }
    let size = decode83(&chars[0..1])?;
    let (num_y, num_x) = ((size / 9 + 1) as usize, (size % 9 + 1) as usize);
    if chars.len() != 4 + 2 * num_x * num_y {
        return None;
    }
    let maximum = (decode83(&chars[1..2])? + 1) as f32 / 166.0;
    let mut colors = Vec::with_capacity(num_x * num_y);
    for index in 0..num_x * num_y {
        if index == 0 {
            let v = decode83(&chars[2..6])?;
            colors.push([linear(v >> 16), linear((v >> 8) & 255), linear(v & 255)]);
        } else {
            let v = decode83(&chars[4 + index * 2..6 + index * 2])?;
            let part = |q: u32| signed_pow((q as f32 - 9.0) / 9.0, 2.0) * maximum;
            colors.push([part(v / (19 * 19)), part((v / 19) % 19), part(v % 19)]);
        }
    }
    let (w, h) = (width as usize, height as usize);
    let mut pixels = vec![255_u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let mut rgb = [0.0_f32; 3];
            for j in 0..num_y {
                let basis_y = (std::f32::consts::PI * y as f32 * j as f32 / h as f32).cos();
                for i in 0..num_x {
                    let basis = (std::f32::consts::PI * x as f32 * i as f32 / w as f32).cos() * basis_y;
                    let c = colors[i + j * num_x];
                    rgb[0] += c[0] * basis;
                    rgb[1] += c[1] * basis;
                    rgb[2] += c[2] * basis;
                }
            }
            let at = (y * w + x) * 4;
            pixels[at] = srgb(rgb[0]);
            pixels[at + 1] = srgb(rgb[1]);
            pixels[at + 2] = srgb(rgb[2]);
        }
    }
    Some((width, height, pixels))
}

#[cfg(test)]
mod tests {
    use super::decode;

    #[test]
    fn a_known_hash_decodes_to_its_colors() {
        let (w, h, px) = decode("LEHV6nWB2yk8pyo0adR*.7kCMdnj", 8, 8).unwrap_or_default();
        assert_eq!((w, h, px.len()), (8, 8, 256));
        // The photo is warm and light: its average sits well above black.
        let mean = px.chunks(4).map(|p| u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2])).sum::<u32>() / 64 / 3;
        assert!(mean > 60, "{mean}");
    }

    #[test]
    fn malformed_hashes_are_refused() {
        assert!(decode("", 8, 8).is_none());
        assert!(decode("LEHV6nWB2yk8", 8, 8).is_none());
        assert!(decode("LEHV6nWB2yk8pyo0adR*.7kCMdn\u{e9}", 8, 8).is_none());
        assert!(decode("LEHV6nWB2yk8pyo0adR*.7kCMdnj", 4096, 4096).is_none());
    }
}
