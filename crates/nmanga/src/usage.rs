//! What is shown when a command is called the wrong way: how it is used, where its help is, and
//! what was wrong, in the words of the Python version.

use std::error::Error as _;
use std::ffi::OsString;

use anstyle::Style;
use clap::error::{ContextKind, ContextValue, Error, ErrorKind};
use clap::{Arg, Command};

use crate::console::{self, sanitize};
use crate::help;

/// Explains `error`, which came from parsing `args` with `command`.
pub fn show(command: &Command, args: &[OsString], error: &Error) {
    header(command, args);
    let (text, missing) = explain(called(command, args), error);
    console::styled_error(&text);
    // One is named in the message itself.
    if missing.len() > 1 {
        let rows = help::explain(&missing, help::terminal_width());
        console::styled(rows.trim_end());
    }
}

/// How the command in `args` is used, and where its help is.
pub fn header(command: &Command, args: &[OsString]) {
    let command = called(command, args);
    let name = command.get_bin_name().unwrap_or(command.get_name());
    let dim = Style::new().dimmed();
    let quoted = help::LONG.dimmed();
    console::styled(&format!(
        " {}\n\n {dim}Try{dim:#} {quoted}'{name} -h'{quoted:#} {dim}for help{dim:#}\n",
        help::usage(command)
    ));
}

/// The subcommand that was called.
fn called<'a>(root: &'a Command, args: &[OsString]) -> &'a Command {
    // No command that has subcommands takes values before them.
    let words = args.iter().skip(1).filter_map(|arg| arg.to_str());
    let mut command = root;
    for word in words.filter(|word| !word.starts_with('-')) {
        match command.find_subcommand(word) {
            Some(found) => command = found,
            None => break,
        }
    }
    command
}

/// The message, styled, and the arguments that are missing.
fn explain<'a>(command: &'a Command, error: &Error) -> (String, Vec<&'a Arg>) {
    let get = |kind| strings(error.get(kind));
    let first = |kind| get(kind).into_iter().next().unwrap_or_default();
    // Such as `--volume <VOLUME>`, or what was typed when there is no such option.
    let typed = first(ContextKind::InvalidArg);
    let shown = |text: &str| match find(command, text) {
        Some(arg) => name(arg),
        None => quote(help::LONG, text),
    };
    let value = || sanitize(&first(ContextKind::InvalidValue));

    let text = match error.kind() {
        ErrorKind::MissingRequiredArgument => {
            let texts = get(ContextKind::InvalidArg);
            let mut missing: Vec<&Arg> = texts
                .iter()
                .filter_map(|text| find(command, text))
                .collect();
            // The arguments come first. The options are told about once those are there.
            let arguments = missing.iter().any(|arg| arg.is_positional());
            missing.retain(|arg| arg.is_positional() == arguments);
            let text = match missing[..] {
                [arg] if arg.is_positional() => format!("Missing argument {}.", name(arg)),
                [arg] => format!("Missing option {}.", name(arg)),
                // A choice between options, which `clap` writes as `<--comment|--remove>`.
                [] => {
                    let choices = texts.iter().flat_map(|text| text.split('|'));
                    let choices: Vec<String> = choices
                        .map(|text| shown(text.trim_matches(['<', '>'])))
                        .collect();
                    format!("Missing one of {}.", choices.join(", "))
                }
                _ => {
                    let what = if arguments { "arguments" } else { "options" };
                    format!("Missing {} required {what}:", missing.len())
                }
            };
            return (text, missing);
        }
        ErrorKind::InvalidValue if first(ContextKind::InvalidValue).is_empty() => {
            format!("Option {} requires an argument.", shown(&typed))
        }
        ErrorKind::InvalidValue => format!(
            "Invalid value for {}: '{}' is not one of '{}'.",
            shown(&typed),
            value(),
            get(ContextKind::ValidValue).join("', '")
        ),
        ErrorKind::ValueValidation => {
            let reason = error.source().map(ToString::to_string).unwrap_or_default();
            let (reason, value) = (sanitize(&reason), value());
            // Some reasons name the value themselves.
            let value = if reason.contains(&format!("\"{value}\"")) {
                String::new()
            } else {
                format!("'{value}', ")
            };
            format!("Invalid value for {}: {value}{reason}", shown(&typed))
        }
        ErrorKind::UnknownArgument if typed.starts_with('-') => {
            let near = get(ContextKind::SuggestedArg);
            let near = near.iter().map(|text| match find(command, text) {
                Some(arg) => help::spellings(arg),
                None => vec![(help::LONG, text.clone())],
            });
            let near: Vec<String> = near
                .flatten()
                .map(|(style, text)| quote(style, &text))
                .collect();
            let typed = quote(help::LONG, &typed);
            format!("No such option {typed}.{}", did_you_mean(&near))
        }
        ErrorKind::UnknownArgument => {
            format!("Got unexpected extra argument ({})", sanitize(&typed))
        }
        ErrorKind::InvalidSubcommand => {
            let near = get(ContextKind::SuggestedSubcommand);
            let near: Vec<String> = near.iter().map(|word| quote(help::LONG, word)).collect();
            let word = sanitize(&first(ContextKind::InvalidSubcommand));
            format!("No such command '{word}'.{}", did_you_mean(&near))
        }
        ErrorKind::ArgumentConflict => {
            let others = get(ContextKind::PriorArg);
            let others: Vec<String> = others.iter().map(|text| shown(text)).collect();
            let others = others.join(", ");
            format!("{} cannot be used together with {others}.", shown(&typed))
        }
        _ => {
            let text = error.render().to_string();
            let text = text.strip_prefix("error: ").unwrap_or(&text);
            sanitize(text.split("\n\n").next().unwrap_or(text))
        }
    };
    (text, Vec::new())
}

fn strings(value: Option<&ContextValue>) -> Vec<String> {
    match value {
        Some(ContextValue::String(text)) => vec![text.clone()],
        Some(ContextValue::Strings(texts)) => texts.clone(),
        _ => Vec::new(),
    }
}

fn quote(style: Style, text: &str) -> String {
    format!("'{style}{}{style:#}'", sanitize(text))
}

/// Such as `'-vol' / '--volume'`.
fn name(arg: &Arg) -> String {
    let names = help::spellings(arg);
    let names = names.iter().map(|(style, text)| quote(*style, text));
    names.collect::<Vec<_>>().join(" / ")
}

fn did_you_mean(near: &[String]) -> String {
    match near {
        [] => String::new(),
        [one] => format!(" (Did you mean {one}?)"),
        _ => format!(" (Did you mean one of: {}?)", near.join(", ")),
    }
}

/// The argument `clap` writes as `text`: `--volume <VOLUME>`, `--volume` or `<FOLDER_PATH>`.
fn find<'a>(command: &'a Command, text: &str) -> Option<&'a Arg> {
    let word = text.split([' ', '=']).next().unwrap_or(text);
    command.get_arguments().find(|arg| {
        if arg.is_positional() {
            let shown = text.trim_matches(['<', '>', '[', ']', '.']);
            help::spellings(arg).iter().any(|(_, name)| name == shown)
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
        let option = |name: &'static str| Arg::new(name).long(name).value_name("TEXT");
        Command::new("nmanga").subcommand(
            Command::new("pack")
                .arg(Arg::new("path").value_name("FOLDER_PATH").required(true))
                .arg(option("title").short('t').required(true))
                .arg(option("year").required(true))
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

    #[test]
    fn mistakes_are_explained() {
        for (line, expected) in [
            ("nmanga pack", "Missing argument 'FOLDER_PATH'."),
            ("nmanga pack x", "Missing 2 required options:"),
            ("nmanga pack x --year 1", "Missing option '-t' / '--title'."),
            ("nmanga pack -t a", "Missing argument 'FOLDER_PATH'."),
            (
                "nmanga pak",
                "No such command 'pak'. (Did you mean 'pack'?)",
            ),
            (
                "nmanga pack x -t a --volum 1",
                "No such option '--volum'. (Did you mean one of: '-vol', '--volume'?)",
            ),
            ("nmanga pack x -t a y", "Got unexpected extra argument (y)"),
            (
                "nmanga pack x -t",
                "Option '-t' / '--title' requires an argument.",
            ),
            (
                "nmanga pack x -t a --mode zip",
                "Invalid value for '--mode': 'zip' is not one of 'cbz', 'cb7'.",
            ),
            (
                "nmanga pack x -t a --volume b",
                "Invalid value for '-vol' / '--volume': 'b', invalid digit found in string",
            ),
            (
                "nmanga pack x -t a --force --mode cbz",
                "'--force' cannot be used together with '--mode'.",
            ),
        ] {
            let args: Vec<OsString> = line.split(' ').map(Into::into).collect();
            let mut root = command();
            let error = root.try_get_matches_from_mut(&args).unwrap_err();
            let (text, missing) = explain(called(&root, &args), &error);
            let text = anstream::adapter::strip_str(&text).to_string();
            assert_eq!(text, expected, "{line}");
            let count = usize::from(text.starts_with("Missing"));
            let count = if text.ends_with(':') { 2 } else { count };
            assert_eq!(missing.len(), count, "{line}");
        }
    }
}
