//! What the header of a JPEG says, for one that is saved as the page.

use std::borrow::Cow;

pub(super) struct Jpeg<'a> {
    /// Without what comes before it, and what viewers of a PDF ignore but others do not.
    pub data: Cow<'a, [u8]>,
    pub size: (u32, u32),
    /// 1 is gray and 3 is color.
    pub channels: u8,
    /// Whether its end is missing.
    pub is_cut: bool,
}

/// None if it is not one, or its header is damaged.
pub(super) fn read(data: Cow<'_, [u8]>) -> Option<Jpeg<'_>> {
    /// Some files have a line break before it.
    const MOST_BEFORE: usize = 1024;
    let begin = &data[..data.len().min(MOST_BEFORE)];
    let start = begin.windows(3).position(|at| at == [0xFF, 0xD8, 0xFF])?;
    let mut left_out = Vec::new();
    let mut frame = None;
    let mut at = start + 2;
    loop {
        if *data.get(at)? != 0xFF {
            return None;
        }
        let kind = *data.get(at + 1)?;
        if kind == 0xFF {
            // Padding.
            at += 1;
            continue;
        }
        let length = u16::from_be_bytes([*data.get(at + 2)?, *data.get(at + 3)?]);
        let end = at + 2 + usize::from(length);
        let part = data.get(at + 4..end)?;
        match kind {
            0xDA => break,
            0xC4 | 0xC8 | 0xCC => {}
            0xC0..=0xCF => {
                let &[_, y1, y0, x1, x0, channels, ..] = part else {
                    return None;
                };
                let side = |high, low| u32::from(u16::from_be_bytes([high, low]));
                frame = Some(((side(x1, x0), side(y1, y0)), channels));
            }
            // It can say that the image is turned.
            0xE1 if part.starts_with(b"Exif\0") => left_out.push(at..end),
            // The color space of the PDF counts, and that was sRGB.
            0xE2 if part.starts_with(b"ICC_PROFILE\0") && !is_srgb(part) => {
                left_out.push(at..end);
            }
            _ => {}
        }
        at = end;
    }
    let (size, channels) = frame.filter(|&((width, height), _)| width > 0 && height > 0)?;
    let is_cut = !data[at..].windows(2).any(|at| at == [0xFF, 0xD9]);
    let data = if start == 0 && left_out.is_empty() {
        data
    } else {
        let mut kept = Vec::with_capacity(data.len());
        let mut from = start;
        for part in left_out {
            kept.extend_from_slice(&data[from..part.start]);
            from = part.end;
        }
        kept.extend_from_slice(&data[from..]);
        kept.into()
    };
    Some(Jpeg {
        data,
        size,
        channels,
        is_cut,
    })
}

/// Whether a color profile says that it is sRGB.
pub(super) fn is_srgb(profile: &[u8]) -> bool {
    // Newer profiles have two bytes for each letter.
    let text: Vec<u8> = profile.iter().copied().filter(|&byte| byte != 0).collect();
    text.windows(4).any(|word| word == b"sRGB")
}
