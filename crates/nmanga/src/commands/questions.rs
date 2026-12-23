//! What `releases` and `manualsplit` ask, such as `inquire_chapter_ranges` of the Python version.
//!
//! Each answer is checked by the parser that reads it, while it is typed.

use nmanga_core::number::{ChapterRange, Number, Volume, format_volume_text, parse_ch_ranges};

use super::config::not_empty;
use crate::console::{confirm, text};

fn chapter_number(input: &str) -> Result<(), &'static str> {
    let number = input.parse::<Number>();
    number
        .map(drop)
        .map_err(|_| "use a number such as 12 or 12.5")
}

fn chapter_pages(input: &str) -> Result<(), &'static str> {
    let pages = parse_ch_ranges(input);
    pages
        .map(drop)
        .map_err(|_| "use 21, 1-20 or 1,5-20, with the first page of a range before its last")
}

/// Nothing is fine too.
fn chapter_volume(input: &str) -> Result<(), &'static str> {
    if input.trim().is_empty() || input.parse::<Volume>().is_ok() {
        return Ok(());
    }
    Err("use 1, 1.5, 1-2 for an omnibus, or nothing")
}

fn page_number(input: &str) -> Result<(), &'static str> {
    let page = input.trim().parse::<u32>();
    page.map(drop).map_err(|_| "use a page number such as 5")
}

/// Asks for one chapter after another. `volume` is what a chapter has unless `ask_volume` is set
/// and another one is given.
pub fn chapter_ranges(
    titled: bool,
    ask_volume: bool,
    volume: Option<Volume>,
) -> color_eyre::Result<Vec<ChapterRange>> {
    let default = format_volume_text(volume, None, false, ".").unwrap_or_default();
    let empty = if default.is_empty() {
        "empty for none"
    } else {
        "empty keeps the default"
    };
    let volume_question = format!("Chapter volume: 1, 1.5, or 1-2 for an omnibus, {empty}");

    let mut chapters = Vec::new();
    loop {
        let number = text(
            "Chapter number, such as 12 or 12.5 (1.05 is read as 1.5)",
            "",
            chapter_number,
        )?
        .parse()?;
        let answer = text(
            "Chapter pages: 21 (from there to the end), 1-20, or 1,5-20",
            "",
            chapter_pages,
        )?;
        let (pages, is_single) = parse_ch_ranges(&answer)?;
        let name = if titled {
            let title = text("Chapter title", "", not_empty)?;
            Some(title.trim().to_owned())
        } else {
            None
        };
        let mut own = volume;
        if ask_volume {
            let answer = text(&volume_question, &default, chapter_volume)?;
            if !answer.trim().is_empty() {
                own = Some(answer.parse()?);
            }
        }
        chapters.push(ChapterRange {
            number,
            name,
            pages,
            is_single,
            volume: own,
        });
        if !confirm("Do you want to add another chapter?", false)? {
            return Ok(chapters);
        }
    }
}

/// Asks for pages and something about each of them, until told to stop.
pub fn pages_with(question: &str) -> color_eyre::Result<Vec<(u32, String)>> {
    let mut pages = Vec::new();
    loop {
        let page = text("Page number", "", page_number)?.trim().parse()?;
        let value = text(question, "", not_empty)?;
        pages.push((page, value.trim().to_owned()));
        if !confirm("Do you want to add another naming?", false)? {
            return Ok(pages);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_checked_by_the_core_parsers() {
        for good in ["12", "12.5", "1.05"] {
            assert!(chapter_number(good).is_ok(), "{good}");
        }
        for bad in ["", "a", "-1", "1,5"] {
            assert!(chapter_number(bad).is_err(), "{bad}");
        }
        for good in ["21", "1-20", "1,5-20"] {
            assert!(chapter_pages(good).is_ok(), "{good}");
        }
        for bad in ["", "20-1", "1,,2", "all"] {
            assert!(chapter_pages(bad).is_err(), "{bad}");
        }
        for good in ["", " ", "1", "v01-02"] {
            assert!(chapter_volume(good).is_ok(), "{good}");
        }
        assert!(chapter_volume("2-1").is_err());
        assert!(page_number(" 5 ").is_ok());
        assert!(page_number("-5").is_err());
    }
}
