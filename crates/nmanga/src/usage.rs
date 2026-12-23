//! What is shown when a command is called the wrong way.
//!
//! The text of `clap` names options by their long name only, and explains none of them.

use std::error::Error as _;
use std::ffi::OsString;

use clap::error::{ContextKind, ContextValue, Error, ErrorKind};
use clap::{Arg, Command};

use crate::console;
use crate::help::{argument_name, summary};

/// Explains `error`, which came from parsing `args` with `command`.
pub fn show(command: &Command, args: &[OsString], error: &Error) {
    let (command, name) = called(command, args);
    let (text, rows) = explain(command, &name, error);
    console::error(&text);
    console::rows(&rows);
    console::hint(&format!("Run `{name} --help` to see how it is used."));
}

/// The subcommand that was called, and its full name.
fn called<'a>(root: &'a Command, args: &[OsString]) -> (&'a Command, String) {
    let mut command = root;
    let mut name = root.get_name().to_owned();
    // No command that has subcommands takes values before them.
    let words = args.iter().skip(1).filter_map(|arg| arg.to_str());
    for word in words.filter(|word| !word.starts_with('-')) {
        let Some(found) = command.find_subcommand(word) else {
            break;
        };
        command = found;
        name = format!("{name} {}", found.get_name());
    }
    (command, name)
}

/// A name and what it does.
type Row = (String, String);

fn explain(command: &Command, name: &str, error: &Error) -> (String, Vec<Row>) {
    let get = |kind| strings(error.get(kind));
    let first = |kind| get(kind).into_iter().next().unwrap_or_default();
    // Such as `--volume <VOLUME>`, or the names of the choices.
    let argument = first(ContextKind::InvalidArg);
    let known = find(command, &argument);
    let shown = known.map_or_else(|| argument.clone(), argument_name);
    let row = |arg: &Arg| (argument_name(arg), summary(arg));

    match error.kind() {
        ErrorKind::MissingRequiredArgument => {
            let missing = get(ContextKind::InvalidArg);
            let what = if missing.len() == 1 { "this" } else { "these" };
            let rows = missing
                .into_iter()
                .map(|text| find(command, &text).map_or((text, String::new()), row))
                .collect();
            (format!("`{name}` also needs {what}:"), rows)
        }
        ErrorKind::InvalidValue if first(ContextKind::InvalidValue).is_empty() => {
            (format!("`{shown}` needs a value"), choices(error))
        }
        ErrorKind::InvalidValue => {
            let value = first(ContextKind::InvalidValue);
            let near = did_you_mean(get(ContextKind::SuggestedValue));
            let text = format!("`{value}` is not a choice for `{shown}`{near}");
            (text, choices(error))
        }
        ErrorKind::ValueValidation => {
            let value = first(ContextKind::InvalidValue);
            let reason = error
                .source()
                .map_or(String::new(), |reason| format!("\n{reason}"));
            (
                format!("`{value}` does not work for `{shown}`{reason}"),
                Vec::new(),
            )
        }
        ErrorKind::UnknownArgument => {
            let near = get(ContextKind::SuggestedArg)
                .iter()
                .map(|text| find(command, text).map_or_else(|| text.clone(), argument_name))
                .collect();
            let kind = if argument.starts_with('-') {
                "has no option"
            } else {
                "does not take"
            };
            let near = did_you_mean(near);
            (format!("`{name}` {kind} `{argument}`{near}"), Vec::new())
        }
        ErrorKind::InvalidSubcommand => {
            let word = first(ContextKind::InvalidSubcommand);
            let near = did_you_mean(get(ContextKind::SuggestedSubcommand));
            (
                format!("`{name}` has no command `{word}`{near}"),
                Vec::new(),
            )
        }
        ErrorKind::ArgumentConflict => {
            let others = get(ContextKind::PriorArg);
            let others: Vec<String> = others
                .into_iter()
                .map(|text| find(command, &text).map_or(text, argument_name))
                .collect();
            let text = if others.is_empty() {
                format!("`{shown}` cannot be used here")
            } else {
                format!("`{shown}` cannot be used with `{}`", others.join("`, `"))
            };
            (text, Vec::new())
        }
        _ => {
            let text = error.render().to_string();
            let text = text.strip_prefix("error: ").unwrap_or(&text);
            let text = text.split("\n\n").next().unwrap_or(text);
            (text.trim_end().to_owned(), Vec::new())
        }
    }
}

fn strings(value: Option<&ContextValue>) -> Vec<String> {
    match value {
        Some(ContextValue::String(text)) => vec![text.clone()],
        Some(ContextValue::Strings(texts)) => texts.clone(),
        _ => Vec::new(),
    }
}

fn choices(error: &Error) -> Vec<Row> {
    let choices = strings(error.get(ContextKind::ValidValue));
    if choices.is_empty() {
        return Vec::new();
    }
    vec![("choices".to_owned(), choices.join(", "))]
}

fn did_you_mean(near: Vec<String>) -> String {
    if near.is_empty() {
        return String::new();
    }
    format!(", did you mean `{}`?", near.join("` or `"))
}

/// The argument `clap` writes as `text`: `--volume <VOLUME>`, `--volume` or `<FOLDER_PATH>`.
fn find<'a>(command: &'a Command, text: &str) -> Option<&'a Arg> {
    let word = text.split([' ', '=']).next().unwrap_or(text);
    command.get_arguments().find(|arg| {
        if arg.is_positional() {
            let name = |text: &str| text.trim_matches(['<', '>', '[', ']', '.']).to_owned();
            name(&argument_name(arg)) == name(text)
        } else {
            let long = arg
                .get_long()
                .is_some_and(|long| word == format!("--{long}"));
            long || arg
                .get_short()
                .is_some_and(|short| word == format!("-{short}"))
        }
    })
}

#[cfg(test)]
mod tests {
    use clap::ArgAction;
    use clap::builder::PossibleValuesParser;

    use super::*;

    fn command() -> Command {
        let option = |name: &'static str| Arg::new(name).long(name).help(format!("The {name}"));
        Command::new("nmanga").subcommand(
            Command::new("pack")
                .arg(Arg::new("path").value_name("FOLDER_PATH").required(true))
                .arg(option("title").short('t').required(true))
                .arg(
                    option("volume")
                        .alias("vol")
                        .value_parser(clap::value_parser!(u8)),
                )
                .arg(option("mode").value_parser(PossibleValuesParser::new(["cbz", "cb7"])))
                .arg(
                    option("force")
                        .action(ArgAction::SetTrue)
                        .conflicts_with("mode"),
                ),
        )
    }

    fn explained(line: &str) -> (String, Vec<Row>) {
        let args: Vec<OsString> = line.split(' ').map(Into::into).collect();
        let mut root = command();
        let error = root.try_get_matches_from_mut(&args).unwrap_err();
        let (command, name) = called(&root, &args);
        explain(command, &name, &error)
    }

    #[test]
    fn missing_arguments_are_listed_with_their_help() {
        let (text, rows) = explained("nmanga pack");
        assert_eq!(text, "`nmanga pack` also needs these:");
        let mut names: Vec<&str> = rows.iter().map(|(name, _)| &**name).collect();
        names.sort_unstable();
        assert_eq!(names, ["-t, --title <TITLE>", "<FOLDER_PATH>"]);
        assert!(rows.iter().any(|(_, help)| help == "The title"));

        let (text, rows) = explained("nmanga pack x");
        assert_eq!(text, "`nmanga pack` also needs this:");
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn one_line_for_everything_else() {
        for (line, expected) in [
            (
                "nmanga pak",
                "`nmanga` has no command `pak`, did you mean `pack`?",
            ),
            (
                "nmanga pack x -t a --volum 1",
                "`nmanga pack` has no option `--volum`, did you mean `-vol, --volume <VOLUME>`?",
            ),
            ("nmanga pack x -t a y", "`nmanga pack` does not take `y`"),
            ("nmanga pack x -t", "`-t, --title <TITLE>` needs a value"),
            (
                "nmanga pack x -t a --mode zip",
                "`zip` is not a choice for `--mode <MODE>`",
            ),
            (
                "nmanga pack x -t a --volume b",
                "`b` does not work for `-vol, --volume <VOLUME>`\ninvalid digit found in string",
            ),
            (
                "nmanga pack x -t a --force --mode cbz",
                "`--force` cannot be used with `--mode <MODE>`",
            ),
        ] {
            assert_eq!(explained(line).0, expected, "{line}");
        }
    }
}
