//! `calc dpi` and `calc size`, which read and round as the Python version does.

use clap::Subcommand;

use crate::console;

#[derive(Debug, Subcommand)]
pub enum Calc {
    /// Calculate DPI from pixel resolution and physical page size
    Dpi {
        /// Pixel width x height, for example 2400x3300
        #[arg(value_parser = resolution)]
        resolution: Pair,
        /// Physical width x height followed by in, cm, or mm, for example 5.83x8.27in
        #[arg(value_parser = page_size)]
        page_size: PageSize,
    },
    /// Calculate pixel dimensions from DPI and physical page size
    Size {
        /// DPI as one value or width x height, for example 300 or 300x300
        #[arg(value_parser = dpi)]
        dpi: Pair,
        /// Physical width x height followed by in, cm, or mm, for example 5.83x8.27in
        #[arg(value_parser = page_size)]
        page_size: PageSize,
    },
}

#[derive(Debug, Clone, Copy)]
pub struct Pair {
    width: f64,
    height: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct PageSize {
    size: Pair,
    /// How many inches one unit is.
    inches: f64,
}

/// Splits at `x`, `×` or a comma.
fn split(text: &str) -> Option<(&str, &str)> {
    let (first, second) = text.split_once(['x', '×', ','])?;
    Some((first.trim(), second.trim()))
}

/// `12`, `12.`, `12.5` or `.5`, without a sign or an exponent.
fn decimal(text: &str) -> Option<f64> {
    if !text
        .bytes()
        .all(|byte| byte.is_ascii_digit() || byte == b'.')
    {
        return None;
    }
    text.parse().ok().filter(|value: &f64| value.is_finite())
}

fn positive(pair: Pair, what: &str) -> Result<Pair, String> {
    if pair.width <= 0.0 || pair.height <= 0.0 {
        return Err(format!("{what} must be greater than zero"));
    }
    Ok(pair)
}

fn resolution(text: &str) -> Result<Pair, String> {
    let whole = |text: &str| {
        let digits = text.bytes().all(|byte| byte.is_ascii_digit());
        digits.then(|| decimal(text)).flatten()
    };
    let pair = split(text.trim()).and_then(|(width, height)| {
        Some(Pair {
            width: whole(width)?,
            height: whole(height)?,
        })
    });
    positive(
        pair.ok_or("use pixel width x height, for example 2400x3300")?,
        "pixel dimensions",
    )
}

fn dpi(text: &str) -> Result<Pair, String> {
    let text = text.trim();
    let (width, height) = split(text).unwrap_or((text, text));
    let pair = decimal(width)
        .zip(decimal(height))
        .map(|(width, height)| Pair { width, height });
    positive(
        pair.ok_or("use one DPI value or width x height, for example 300 or 300x300")?,
        "DPI values",
    )
}

fn page_size(text: &str) -> Result<PageSize, String> {
    const UNITS: [(&str, f64); 5] = [
        ("inches", 1.0),
        ("inch", 1.0),
        ("in", 1.0),
        ("cm", 1.0 / 2.54),
        ("mm", 1.0 / 25.4),
    ];
    // The unit, and the `x` here, may be in capitals.
    let lower = text.trim().to_ascii_lowercase();
    let parsed = UNITS.iter().find_map(|&(unit, inches)| {
        let (width, height) = split(lower.strip_suffix(unit)?.trim_end())?;
        let size = Pair {
            width: decimal(width)?,
            height: decimal(height)?,
        };
        Some(PageSize { size, inches })
    });
    let page = parsed
        .ok_or("use physical width x height followed by in, cm, or mm, for example 5.83x8.27in")?;
    positive(page.size, "physical dimensions")?;
    Ok(page)
}

fn dots_per_inch(pixels: Pair, page: PageSize) -> Pair {
    Pair {
        width: pixels.width / (page.size.width * page.inches),
        height: pixels.height / (page.size.height * page.inches),
    }
}

/// Halves go to the even number, as with `round` in Python.
fn pixel_size(dpi: Pair, page: PageSize) -> Pair {
    Pair {
        width: (page.size.width * page.inches * dpi.width).round_ties_even(),
        height: (page.size.height * page.inches * dpi.height).round_ties_even(),
    }
}

impl Calc {
    pub fn run(self) -> color_eyre::Result<()> {
        match self {
            Self::Dpi {
                resolution,
                page_size,
            } => {
                let dpi = dots_per_inch(resolution, page_size);
                console::info(&format!(
                    "Horizontal DPI: {:.2}\nVertical DPI:   {:.2}",
                    dpi.width, dpi.height
                ));
            }
            Self::Size { dpi, page_size } => {
                let pixels = pixel_size(dpi, page_size);
                console::info(&format!(
                    "Image size: {:.0}x{:.0} px",
                    pixels.width, pixels.height
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dpi_of(pixels: &str, page: &str) -> String {
        let dpi = dots_per_inch(resolution(pixels).unwrap(), page_size(page).unwrap());
        format!("{:.2} {:.2}", dpi.width, dpi.height)
    }

    fn size_of(value: &str, page: &str) -> String {
        let pixels = pixel_size(dpi(value).unwrap(), page_size(page).unwrap());
        format!("{:.0}x{:.0}", pixels.width, pixels.height)
    }

    /// The expected values are what `cli/calc.py` prints.
    #[test]
    fn same_results_as_python() {
        assert_eq!(dpi_of("2400x3300", "5.83x8.27in"), "411.66 399.03");
        assert_eq!(dpi_of(" 2400 × 3300 ", "148x210mm"), "411.89 399.14");
        assert_eq!(dpi_of("1,1", "14.8X21CM"), "0.17 0.12");
        // Exact halves.
        assert_eq!(dpi_of("1x3", "8x8 inches"), "0.12 0.38");
        assert_eq!(size_of("300", "5.83x8.27in"), "1749x2481");
        assert_eq!(size_of("300x600", "148 x 210 mm"), "1748x4961");
        assert_eq!(size_of("1", "0.5x1.5inch"), "0x2");
        assert_eq!(size_of("1", "2.5x3.5in"), "2x4");
        assert_eq!(size_of("600.", ".5x1in"), "300x600");
    }

    #[test]
    fn refused_input() {
        for text in ["2400", "24.5x1", "-1x1", "1X1", "1x1x1", "x1", ""] {
            assert!(resolution(text).unwrap_err().starts_with("use"), "{text}");
        }
        for text in ["", "300dpi", "1e3", "inf", ".", "1x2x3", "+1"] {
            assert!(dpi(text).unwrap_err().starts_with("use"), "{text}");
        }
        for text in ["5x8", "5x8 ft", "5in", "5x8inche", "-5x8in"] {
            assert!(page_size(text).unwrap_err().starts_with("use"), "{text}");
        }
        assert!(resolution("0x1").unwrap_err().contains("greater than zero"));
        assert!(dpi("300x0").unwrap_err().contains("greater than zero"));
        assert!(
            page_size("0x1in")
                .unwrap_err()
                .contains("greater than zero")
        );
    }
}
