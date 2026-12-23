//! Rows and columns, drawn like the tables without a box in the Python version.

use anstyle::{AnsiColor, Style};
use console::measure_text_width;

use crate::console::sanitize;

const FIRST: Style = AnsiColor::Cyan.on_default();
const HEADER: Style = Style::new().bold();
/// Between two columns.
const GAP: usize = 2;
/// Columns are not made narrower than this to fit the terminal.
const NARROWEST: usize = 10;

pub struct Cell {
    style: Style,
    text: String,
}

impl Cell {
    pub fn new(style: Style, text: impl Into<String>) -> Self {
        // A new line in a file name cannot pass for a row of its own.
        let text = sanitize(&text.into()).replace('\n', "\u{fffd}");
        Self { style, text }
    }
}

impl<T: Into<String>> From<T> for Cell {
    fn from(text: T) -> Self {
        Self::new(Style::new(), text)
    }
}

/// Columns without any content are left out, and numbers go to the right. With a `width`, the
/// widest columns are folded until it fits.
pub fn draw(headers: &[&str], rows: &[Vec<Cell>], width: Option<usize>) -> String {
    struct Column<'a> {
        cells: Vec<(Style, &'a str)>,
        width: usize,
        numbers: bool,
    }

    let mut columns = Vec::new();
    for (at, header) in headers.iter().enumerate() {
        let cells = || rows.iter().filter_map(|row| row.get(at));
        let mut filled = cells().filter(|cell| !cell.text.is_empty()).peekable();
        if filled.peek().is_none() {
            continue;
        }
        let numbers = filled.all(|cell| cell.text.parse::<f64>().is_ok());
        let cells: Vec<(Style, &str)> = std::iter::once((HEADER, *header))
            .chain(cells().map(|cell| {
                let plain = at == 0 && cell.style == Style::new();
                (if plain { FIRST } else { cell.style }, cell.text.as_str())
            }))
            .collect();
        let width = cells.iter().map(|(_, text)| measure_text_width(text));
        columns.push(Column {
            width: width.max().unwrap_or(0),
            cells,
            numbers,
        });
    }

    let gaps = GAP * columns.len().saturating_sub(1);
    let mut total = gaps + columns.iter().map(|column| column.width).sum::<usize>();
    while width.is_some_and(|width| total > width) {
        match columns.iter_mut().max_by_key(|column| column.width) {
            Some(widest) if widest.width > NARROWEST => widest.width -= 1,
            _ => break,
        }
        total -= 1;
    }

    let mut lines = Vec::new();
    for row in 0..=rows.len() {
        let folded: Vec<Vec<String>> = columns
            .iter()
            .map(|column| fold(column.cells[row].1, column.width))
            .collect();
        for at in 0..folded.iter().map(Vec::len).max().unwrap_or(0) {
            let mut line = String::new();
            let mut padding = 0;
            for (column, parts) in columns.iter().zip(&folded) {
                let text = parts.get(at).map_or("", String::as_str);
                let space = column.width.saturating_sub(measure_text_width(text));
                let (before, after) = if column.numbers {
                    (space, 0)
                } else {
                    (0, space)
                };
                // Padding is only written before more text, so that no line ends in spaces.
                padding += before;
                if !text.is_empty() {
                    let style = column.cells[row].0;
                    line.push_str(&" ".repeat(padding));
                    line.push_str(&format!("{style}{text}{style:#}"));
                    padding = 0;
                }
                padding += after + GAP;
            }
            lines.push(line);
        }
    }
    lines.join("\n")
}

/// Cuts text into parts of at most `width`. It always has one, even for an empty text.
fn fold(text: &str, width: usize) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut used = 0;
    for c in text.chars() {
        let length = measure_text_width(c.encode_utf8(&mut [0; 4]));
        if used + length > width {
            parts.push(String::new());
            used = 0;
        }
        used += length;
        if let Some(part) = parts.last_mut() {
            part.push(c);
        }
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(headers: &[&str], rows: &[&[&str]], width: Option<usize>) -> String {
        let rows: Vec<Vec<Cell>> = rows
            .iter()
            .map(|row| row.iter().map(|&text| text.into()).collect())
            .collect();
        anstream::adapter::strip_str(&draw(headers, &rows, width)).to_string()
    }

    #[test]
    fn columns_line_up() {
        let rows: &[&[&str]] = &[&["ねこ.png", "9", "", "a"], &["b.png", "10", "", ""]];
        assert_eq!(
            plain(&["image", "bits", "none", "note"], rows, None),
            "image     bits  note\nねこ.png     9  a\nb.png       10"
        );
    }

    #[test]
    fn wide_columns_are_folded_and_nothing_is_lost() {
        let rows: &[&[&str]] = &[&["abcdefghijklmnop", "ねこねこねこねこ", "1"]];
        let text = plain(&["old", "new", "n"], rows, Some(27));
        assert_eq!(
            text,
            "old          new          n\n\
             abcdefghijk  ねこねこね   1\n\
             lmnop        こねこ"
        );
        for width in 0..60 {
            let text = plain(&["old", "new", "n"], rows, Some(width));
            let widest = text.lines().map(measure_text_width).max();
            assert!(widest <= Some(width.max(25)), "{width}: {text}");
        }
    }

    #[test]
    fn a_new_line_does_not_make_a_row() {
        let text = plain(&["image"], &[&["a\nb\x1b[2J"]], None);
        assert_eq!(text.lines().count(), 2);
        assert!(!text.contains('\x1b'));
    }
}
