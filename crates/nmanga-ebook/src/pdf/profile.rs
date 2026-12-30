//! Color profiles of gray images, which say how much light each shade is.
//!
//! One for a press can say that black is the dark gray which its ink has on paper. That is right for a
//! proof, but not for a screen.

use super::black::BLACK;

const SHADES: usize = 256;
/// How far a shade can be from the usual one, of 1.
const CLOSE: f64 = 2.0 / 255.0;

/// What to do with a gray profile so that black is black, see [`check`].
#[derive(Debug, PartialEq)]
pub(super) enum Gray {
    /// It shows what gray without a profile does.
    Usual,
    /// Its black is black already.
    Kept,
    /// The same profile with a real black.
    Fixed(Vec<u8>),
}

/// None if it cannot be read, or not as a curve.
pub(super) fn check(profile: &[u8]) -> Option<Gray> {
    let number = |at: usize| {
        Some(u32::from_be_bytes(
            profile.get(at..at + 4)?.try_into().ok()?,
        ))
    };
    // From gray to a color as the eye sees it. Those to Lab have another kind of curve.
    if profile.get(16..24)? != b"GRAYXYZ " {
        return None;
    }
    let tags = profile.get(132..)?.as_chunks::<12>().0;
    let mut tags = tags.iter().take(number(128)? as usize);
    let tag = 132 + 12 * tags.position(|tag| tag.starts_with(b"kTRC"))?;
    let (start, length) = (number(tag + 4)? as usize, number(tag + 8)? as usize);
    let mut light = light(profile.get(start..start.checked_add(length)?)?)?;

    let (black, white) = (light[0], light[SHADES - 1]);
    if white - black < 0.5 {
        return None;
    }
    let is_lifted = shade(black) > f64::from(BLACK);
    if is_lifted {
        // Mixing light is what paper does with ink, so the other shades keep their distances.
        for light in &mut light {
            *light = (*light - black) / (white - black) * white;
        }
    }
    let is_like = |usual: &dyn Fn(f64) -> f64| {
        let mut shades = light.iter().enumerate();
        shades.all(|(at, &light)| (shade(light) - usual(at as f64 / 255.0)).abs() <= CLOSE)
    };
    // Most files say 2.2 for what everything shows as sRGB.
    if is_like(&|value| value) || is_like(&|value| shade(value.powf(2.2))) {
        return Some(Gray::Usual);
    }
    if !is_lifted {
        return Some(Gray::Kept);
    }
    // The new curve comes last, and the old one is not used by anything then.
    let mut new = profile.to_vec();
    new.resize(new.len().next_multiple_of(4), 0);
    let start = new.len();
    new.extend(b"curv\0\0\0\0");
    new.extend((SHADES as u32).to_be_bytes());
    for light in light {
        new.extend(((light * 65535.0).round() as u16).to_be_bytes());
    }
    let length = (new.len() - start) as u32;
    let size = new.len() as u32;
    new[..4].copy_from_slice(&size.to_be_bytes());
    new[tag + 4..tag + 8].copy_from_slice(&(start as u32).to_be_bytes());
    new[tag + 8..tag + 12].copy_from_slice(&length.to_be_bytes());
    Some(Gray::Fixed(new))
}

/// How much light each shade is, from 0 to 1.
fn light(curve: &[u8]) -> Option<Vec<f64>> {
    let short = |at: usize| {
        let bytes = curve.get(at..at + 2)?;
        Some(f64::from(u16::from_be_bytes(bytes.try_into().ok()?)))
    };
    let shades = (0..SHADES).map(|at| at as f64 / (SHADES - 1) as f64);
    let light: Vec<f64> = match curve.get(..4)? {
        b"curv" => {
            let count = u32::from_be_bytes(curve.get(8..12)?.try_into().ok()?) as usize;
            match count {
                0 => shades.collect(),
                1 => {
                    let gamma = short(12)? / 256.0;
                    shades.map(|value| value.powf(gamma)).collect()
                }
                _ => {
                    let table = curve.get(12..count.checked_mul(2)?.checked_add(12)?)?;
                    let table = table.as_chunks::<2>().0;
                    let at = |place: usize| f64::from(u16::from_be_bytes(table[place])) / 65535.0;
                    let between = |value: f64| {
                        let place = value * (count - 1) as f64;
                        let low = place as usize;
                        let high = (low + 1).min(count - 1);
                        at(low) + (at(high) - at(low)) * place.fract()
                    };
                    shades.map(between).collect()
                }
            }
        }
        b"para" => {
            let kind = short(8)? as usize;
            let count = *[1, 3, 4, 5, 7].get(kind)?;
            let numbers = curve.get(12..12 + count * 4)?.as_chunks::<4>().0;
            let numbers = numbers
                .iter()
                .map(|&n| f64::from(i32::from_be_bytes(n)) / 65536.0);
            let numbers: Vec<f64> = numbers.collect();
            // Every kind is this one with some numbers left out: (ax + b)^g + e from d on, and
            // cx + f before.
            let [g, a, b, c, d, e, f] = match numbers[..] {
                [g] => [g, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                [g, a, b] => [g, a, b, 0.0, -b / a, 0.0, 0.0],
                [g, a, b, c] => [g, a, b, 0.0, -b / a, c, c],
                [g, a, b, c, d] => [g, a, b, c, d, 0.0, 0.0],
                [g, a, b, c, d, e, f] => [g, a, b, c, d, e, f],
                _ => return None,
            };
            let curve = |value: f64| match value >= d {
                true => (a * value + b).powf(g) + e,
                false => c * value + f,
            };
            shades.map(curve).collect()
        }
        _ => return None,
    };
    let is_known = light.iter().all(|light| light.is_finite());
    is_known.then(|| {
        light
            .into_iter()
            .map(|light| light.clamp(0.0, 1.0))
            .collect()
    })
}

/// The shade that a screen shows for so much light, as sRGB says.
fn shade(light: f64) -> f64 {
    if light <= 0.003_130_8 {
        light * 12.92
    } else {
        1.055 * light.powf(1.0 / 2.4) - 0.055
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(curve: &[u8]) -> Vec<u8> {
        let mut data = vec![0; 128];
        data[16..24].copy_from_slice(b"GRAYXYZ ");
        data.extend(1u32.to_be_bytes());
        data.extend(b"kTRC");
        data.extend(144u32.to_be_bytes());
        data.extend((curve.len() as u32).to_be_bytes());
        data.extend(curve);
        data
    }

    fn table(light: impl Fn(f64) -> f64) -> Vec<u8> {
        let values = (0..1024).map(|at| (light(f64::from(at) / 1023.0) * 65535.0) as u16);
        let values = values.flat_map(u16::to_be_bytes);
        let start = [&b"curv\0\0\0\0"[..], &1024u32.to_be_bytes()].concat();
        start.into_iter().chain(values).collect()
    }

    fn parameters(kind: u8, numbers: &[f64]) -> Vec<u8> {
        let numbers = numbers.iter().map(|n| (n * 65536.0).round() as i32);
        let start = [b'p', b'a', b'r', b'a', 0, 0, 0, 0, 0, kind, 0, 0];
        start
            .into_iter()
            .chain(numbers.flat_map(i32::to_be_bytes))
            .collect()
    }

    #[test]
    fn only_black_changes() {
        let gamma = |gamma: u16| [&b"curv\0\0\0\0\0\0\0\x01"[..], &gamma.to_be_bytes()].concat();
        assert_eq!(check(&profile(&gamma(0x0233))), Some(Gray::Usual));
        assert_eq!(check(&profile(&gamma(0x01CD))), Some(Gray::Kept));
        assert_eq!(check(&profile(b"curv\0\0\0\0\0\0\0\0")), Some(Gray::Kept));
        let srgb = parameters(3, &[2.4, 1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.04045]);
        assert_eq!(check(&profile(&srgb)), Some(Gray::Usual));

        let lifted = |value: f64| 0.02 + 0.98 * value.powf(2.8);
        let Some(Gray::Fixed(fixed)) = check(&profile(&table(lifted))) else {
            panic!("it is still gray");
        };
        assert_eq!(check(&fixed), Some(Gray::Kept));
        assert_eq!(fixed[..4], (fixed.len() as u32).to_be_bytes());
        let start = u32::from_be_bytes(fixed[136..140].try_into().unwrap()) as usize;
        let light = light(&fixed[start..]).unwrap();
        assert_eq!((light[0], light[255]), (0.0, 1.0));
        assert!((light[128] - (128f64 / 255.0).powf(2.8)).abs() < 1e-3);
        // Without the light of the paper it is what most files say.
        let usual = |value: f64| 0.02 + 0.98 * value.powf(2.2);
        assert_eq!(check(&profile(&table(usual))), Some(Gray::Usual));
    }

    #[test]
    fn a_damaged_profile_is_not_read() {
        let whole = profile(&table(|value| value.powi(3)));
        for length in 0..whole.len() {
            assert_eq!(check(&whole[..length]), None, "{length}");
        }
        for (at, value) in [
            (16, b'R'),
            (20, b'L'),
            (128, 255),
            (136, 255),
            (140, 255),
            (144, 0),
        ] {
            let mut other = whole.clone();
            other[at] = value;
            let is_fine = at == 128;
            assert_eq!(check(&other).is_some(), is_fine, "{at}");
        }
        assert_eq!(check(&profile(&parameters(1, &[2.0, 0.0, 0.0]))), None);
        assert_eq!(check(&profile(&table(|value| 1.0 - value))), None);
    }
}
