//! `config`: the menus of the Python version, with its two bugs fixed. The publication type
//! question names what it asks for, and cancelling saves none of the changes.

use std::fs;

use color_eyre::eyre::{OptionExt, WrapErr};
use nmanga_core::config::{self, Config, Defaults};
use nmanga_core::naming::MANGA_PUBLICATION_TYPES;

use crate::console::{self, select, text};
use crate::settings::SETTINGS;

pub fn run() -> color_eyre::Result<()> {
    let path = config::default_path()
        .ok_or_eyre("cannot find your home folder, so there is no config to change")?;
    let original = &SETTINGS.config;
    let broken = SETTINGS.error.as_ref();
    let backup = path.with_extension("json.broken");
    if let Some(error) = broken {
        console::warn(&format!(
            "{error}\nThese are the defaults. Saving replaces the file and keeps the old one as {}.",
            backup.display()
        ));
    }

    let mut edited = original.clone();
    let save = menu(&mut edited)?;
    let Some(new) = to_write(original, edited, save, broken.is_some()) else {
        console::skipped("Canceled, nothing was changed");
        return Ok(());
    };
    if broken.is_some() {
        fs::copy(&path, &backup).wrap_err_with(|| {
            format!(
                "cannot keep a copy of the old config as {}, nothing was changed",
                backup.display()
            )
        })?;
    }
    new.save(&path)?;
    if save {
        console::done(&format!("Saved the config to {}", path.display()));
    } else {
        console::skipped("Canceled, no setting was changed");
    }
    Ok(())
}

/// What to write once the menu is left.
///
/// Cancelling the first time still writes the config as it was, which stops the first time
/// warning.
fn to_write(original: &Config, edited: Config, save: bool, broken: bool) -> Option<Config> {
    let mut config = if save {
        edited
    } else if original.is_first_time && !broken {
        original.clone()
    } else {
        return None;
    };
    config.is_first_time = false;
    Some(config)
}

/// Returns whether to save.
fn menu(config: &mut Config) -> color_eyre::Result<bool> {
    loop {
        let choices = [
            "Configure defaults",
            "Configure experimentals",
            "Save",
            "Cancel",
        ];
        match select("Select what you want to configure", &choices, 0)? {
            0 => defaults(&mut config.defaults)?,
            1 => experimentals(config)?,
            choice => return Ok(choice == 2),
        }
    }
}

pub(super) fn not_empty(input: &str) -> Result<(), &'static str> {
    match input.trim() {
        "" => Err("this cannot be empty"),
        _ => Ok(()),
    }
}

fn above_zero(input: &str) -> Result<(), &'static str> {
    match input.parse::<u32>() {
        Ok(1..) => Ok(()),
        _ => Err("use a whole number above zero"),
    }
}

fn defaults(defaults: &mut Defaults) -> color_eyre::Result<()> {
    loop {
        let choices = [
            "Configure default bracket type",
            "Configure default ripper credit name",
            "Configure default ripper credit email",
            "Enable `c` prefixing for chapter packing/tagging",
            "Use `#` instead of `x` as special separator",
            "Configure default publication type for releases command",
            "Configure default publication type for releasesch command",
            "Configure low-quality image size threshold (in height pixels)",
            "Configure high-quality image size threshold (in height pixels)",
            "Save",
        ];
        match select(
            "Select what you want to do for defaults section",
            &choices,
            0,
        )? {
            0 => bracket_type(&mut defaults.bracket_type)?,
            1 => {
                defaults.ripper_credit =
                    text("Ripper credit name", &defaults.ripper_credit, not_empty)?;
            }
            2 => {
                defaults.ripper_email =
                    text("Ripper credit email", &defaults.ripper_email, not_empty)?;
            }
            3 => {
                let question = format!(
                    "Enable `c` prefixing for chapter packing? (ex: c001 instead of 001) \
                     [current: {}]",
                    enabled(defaults.chapter_add_c_prefix)
                );
                defaults.chapter_add_c_prefix = enable(&question, defaults.chapter_add_c_prefix)?;
            }
            4 => {
                let question = format!(
                    "Use `#` instead of `x` as special separator [current: {}]",
                    defaults.chapter_special_tag
                );
                let start = usize::from(defaults.chapter_special_tag == "x");
                let picked = select(&question, &["Use `#`", "Use `x`"], start)?;
                defaults.chapter_special_tag = ["#", "x"][picked].to_owned();
            }
            5 => publication_type("releases", &mut defaults.release_publication_type)?,
            6 => publication_type("releasesch", &mut defaults.release_chapter_publication_type)?,
            7 => threshold("Low-Quality", &mut defaults.lq_threshold)?,
            8 => threshold("High-Quality", &mut defaults.hq_threshold)?,
            _ => return Ok(()),
        }
    }
}

fn bracket_type(current: &mut String) -> color_eyre::Result<()> {
    const TYPES: [&str; 3] = ["round", "square", "curly"];
    let choices = [
        "Round bracket type -> (nao)",
        "Square bracket type -> [nao]",
        "Curly bracket type -> {nao}",
    ];
    let start = TYPES.iter().position(|&name| name == current);
    let question = format!("Select default bracket type [current: {current}]");
    let picked = select(&question, &choices, start.unwrap_or(0))?;
    *current = TYPES[picked].to_owned();
    Ok(())
}

fn capitalize(name: &str) -> String {
    let mut chars = name.chars();
    let first = chars.next().map(|first| first.to_ascii_uppercase());
    first.into_iter().chain(chars).collect()
}

fn publication_type(command: &str, current: &mut String) -> color_eyre::Result<()> {
    let choices = MANGA_PUBLICATION_TYPES.map(|kind| {
        format!(
            "{}: {} ('{}'/'{}')",
            capitalize(kind.name),
            kind.description,
            kind.image,
            kind.archive
        )
    });
    let start = MANGA_PUBLICATION_TYPES
        .iter()
        .position(|kind| kind.name == current);
    let question = format!("Select default publication type for {command} [current: {current}]");
    let picked = select(&question, &choices, start.unwrap_or(0))?;
    *current = MANGA_PUBLICATION_TYPES[picked].name.to_owned();
    Ok(())
}

fn threshold(name: &str, current: &mut u32) -> color_eyre::Result<()> {
    let question = format!("Set the {name} threshold (in height pixels)");
    let answer = text(&question, &current.to_string(), above_zero)?;
    // Enter keeps what is there, even a zero from a file edited by hand.
    *current = answer.parse().unwrap_or(*current);
    Ok(())
}

fn enabled(value: bool) -> &'static str {
    if value { "enabled" } else { "disabled" }
}

fn enable(question: &str, current: bool) -> color_eyre::Result<bool> {
    let start = usize::from(!current);
    Ok(select(question, &["Enable", "Disable"], start)? == 0)
}

fn experimentals(config: &mut Config) -> color_eyre::Result<()> {
    loop {
        let picked = select(
            "Select what you want to do for experimentals section",
            &["PNG Tagging", "Save"],
            0,
        )?;
        if picked != 0 {
            return Ok(());
        }
        let current = config.experimentals.png_tag;
        let question = format!(
            "Enable or disable `PNG Tagging`? [current: {}]",
            enabled(current)
        );
        config.experimentals.png_tag = enable(&question, current)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelling_changes_no_setting() {
        let original = Config::default();
        let mut edited = original.clone();
        edited.defaults.ripper_credit = "new".to_owned();

        let saved = to_write(&original, edited.clone(), true, false).unwrap();
        assert_eq!(saved.defaults.ripper_credit, "new");
        assert!(!saved.is_first_time);

        // The first time, only the warning is turned off.
        let canceled = to_write(&original, edited.clone(), false, false).unwrap();
        assert_eq!(canceled.defaults, original.defaults);
        assert!(!canceled.is_first_time);

        let seen = canceled;
        assert_eq!(to_write(&seen, edited.clone(), false, false), None);
        // A broken file is left as it is.
        assert_eq!(to_write(&original, edited, false, true), None);
    }

    #[test]
    fn answers_are_checked() {
        assert!(not_empty(" ").is_err());
        assert!(above_zero("0").is_err());
        assert!(above_zero("-1").is_err());
        assert!(above_zero("1500").is_ok());
        assert_eq!(capitalize("digital-raw"), "Digital-raw");
    }
}
