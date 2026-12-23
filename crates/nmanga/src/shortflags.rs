//! Flags such as `-vol`, which `clap` has no room for.
//!
//! Each is declared as a hidden alias of its long name, `alias = "vol"`, and turned into
//! `--vol` before parsing.

use std::ffi::OsString;

use clap::{Arg, Command};

/// Rewrites `args`, whose first item is the program name, for `command`.
pub fn rewrite(command: &Command, args: Vec<OsString>) -> Vec<OsString> {
    let mut current = command;
    let mut is_value = false;
    let mut literal = false;
    args.into_iter()
        .enumerate()
        .map(|(index, arg)| {
            if index == 0 || literal || std::mem::take(&mut is_value) {
                return arg;
            }
            let Some(text) = arg.to_str() else {
                return arg;
            };
            if text == "--" {
                literal = true;
            } else if let Some(long) = text.strip_prefix("--") {
                is_value = !long.contains('=') && find(current, long).is_some_and(takes_dash_value);
            } else if let Some(body) = text.strip_prefix('-').filter(|body| !body.is_empty()) {
                let name = body.split_once('=').map_or(body, |(name, _)| name);
                // An alias wins over a group of one-letter flags spelled the same way.
                if let Some(option) = find_alias(current, name) {
                    is_value = name == body && takes_dash_value(option);
                    return format!("--{body}").into();
                }
                is_value = group_ends_in_option(current, body);
            } else if let Some(subcommand) = current.find_subcommand(text) {
                current = subcommand;
            }
            arg
        })
        .collect()
}

fn find_alias<'a>(command: &'a Command, name: &str) -> Option<&'a Arg> {
    command.get_arguments().find(|arg| {
        arg.get_all_aliases()
            .is_some_and(|aliases| aliases.contains(&name))
    })
}

fn find<'a>(command: &'a Command, long: &str) -> Option<&'a Arg> {
    command
        .get_arguments()
        .find(|arg| arg.get_long() == Some(long))
        .or_else(|| find_alias(command, long))
}

/// Whether the next argument is this option's value even when it starts with a dash. Without
/// `allow_hyphen_values`, `clap` refuses one, and rewriting it gives the better message.
fn takes_dash_value(arg: &Arg) -> bool {
    arg.get_action().takes_values() && arg.is_allow_hyphen_values_set()
}

/// Whether a group such as `-ft` ends in an option that takes the next argument.
fn group_ends_in_option(command: &Command, group: &str) -> bool {
    for (index, short) in group.char_indices() {
        let Some(arg) = command
            .get_arguments()
            .find(|arg| arg.get_short() == Some(short))
        else {
            return false;
        };
        if arg.get_action().takes_values() {
            return index + short.len_utf8() == group.len() && takes_dash_value(arg);
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use clap::{ArgAction, value_parser};

    use super::*;

    fn command() -> Command {
        Command::new("nmanga")
            .arg(
                Arg::new("verbose")
                    .short('v')
                    .long("verbose")
                    .action(ArgAction::SetTrue),
            )
            .subcommand(
                Command::new("pack")
                    .args_override_self(true)
                    .arg(
                        Arg::new("volume")
                            .long("volume")
                            .alias("vol")
                            .action(ArgAction::Set)
                            .allow_negative_numbers(true)
                            .value_parser(value_parser!(i64)),
                    )
                    .arg(
                        Arg::new("title")
                            .short('t')
                            .long("title")
                            .action(ArgAction::Set)
                            .allow_hyphen_values(true),
                    )
                    .arg(
                        Arg::new("force")
                            .short('f')
                            .long("force")
                            .action(ArgAction::SetTrue),
                    )
                    .arg(Arg::new("path").action(ArgAction::Set)),
            )
    }

    fn check(input: &str, expected: &str) {
        let split = |text: &str| -> Vec<OsString> { text.split(' ').map(Into::into).collect() };
        assert_eq!(
            rewrite(&command(), split(input)),
            split(expected),
            "{input}"
        );
    }

    #[test]
    fn rewrites_aliases_of_the_current_command() {
        check("nmanga pack -vol 1", "nmanga pack --vol 1");
        check("nmanga pack -vol=1", "nmanga pack --vol=1");
        check("nmanga pack x -f -vol 1", "nmanga pack x -f --vol 1");
        check("nmanga -v pack -vol -1", "nmanga -v pack --vol -1");
        check("nmanga pack -vol -1 -vol 2", "nmanga pack --vol -1 --vol 2");
        // Not an option of this command.
        check("nmanga -vol pack", "nmanga -vol pack");
        check("-vol pack -vol", "-vol pack --vol");
    }

    #[test]
    fn leaves_values_alone() {
        check("nmanga pack -- -vol", "nmanga pack -- -vol");
        check("nmanga pack -t -vol", "nmanga pack -t -vol");
        check(
            "nmanga pack --title -vol -vol 1",
            "nmanga pack --title -vol --vol 1",
        );
        check("nmanga pack -ft -vol", "nmanga pack -ft -vol");
        check(
            "nmanga pack --title=x -vol 1",
            "nmanga pack --title=x --vol 1",
        );
        check("nmanga pack -tx -vol 1", "nmanga pack -tx --vol 1");
        // `--volume` takes no word starting with a dash, so this is a flag missing its value.
        check(
            "nmanga pack --volume -vol 1",
            "nmanga pack --volume --vol 1",
        );
    }

    #[test]
    fn clap_reads_the_result() {
        let parse = |text: &str| {
            let args = text.split(' ').map(Into::into).collect();
            let matches = command()
                .try_get_matches_from(rewrite(&command(), args))
                .unwrap();
            let (_, pack) = matches.subcommand().unwrap();
            (
                pack.get_one::<i64>("volume").copied(),
                pack.get_one::<String>("path").cloned(),
                pack.get_one::<String>("title").cloned(),
            )
        };
        assert_eq!(
            parse("n pack -vol=-1 x"),
            (Some(-1), Some("x".into()), None)
        );
        assert_eq!(
            parse("n pack x -vol -1"),
            (Some(-1), Some("x".into()), None)
        );
        assert_eq!(
            parse("n pack -t -vol -- -vol"),
            (None, Some("-vol".into()), Some("-vol".into()))
        );
    }
}
