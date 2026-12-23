//! Help with the multi-letter flags in it, which `clap` cannot draw from hidden aliases.

use anstyle::Style;
use clap::{Arg, Command};
use console::measure_text_width;

use crate::commands::GROUPS;
use crate::console::{NAME, sanitize};

const HEADING: Style = Style::new().bold().underline();

/// The widest the column of names gets. A longer name puts its help on the next line.
const MAX_NAMES: usize = 34;

/// `COLUMNS`, or the width of the terminal, or 80.
pub fn terminal_width() -> usize {
    std::env::var("COLUMNS")
        .ok()
        .and_then(|width| width.parse().ok())
        .or_else(|| {
            let (_, width) = console::Term::stdout().size_checked()?;
            Some(usize::from(width))
        })
        .unwrap_or(80)
        .max(40)
}

/// Replaces the help of `command` and of every subcommand.
pub fn install(command: Command, width: usize) -> Command {
    let mut built = command.clone();
    // Adds `-h`, and gives subcommands their full names for the usage line.
    built.build();
    replace(command, &mut built, width)
}

fn replace(command: Command, built: &mut Command, width: usize) -> Command {
    let text = render(built, width);
    command.override_help(text).mut_subcommands(|sub| {
        match built.find_subcommand_mut(sub.get_name()) {
            Some(built) => replace(sub, built, width),
            None => sub,
        }
    })
}

struct Section {
    heading: String,
    /// A name and what it does.
    rows: Vec<(String, String)>,
}

fn render(command: &mut Command, width: usize) -> String {
    let mut out = String::new();
    if let Some(about) = command.get_long_about().or_else(|| command.get_about()) {
        for line in wrap(&about.to_string(), width) {
            out.push_str(&line);
            out.push('\n');
        }
        out.push('\n');
    }
    out.push_str(&command.render_usage().ansi().to_string());
    out.push('\n');

    let sections = sections(command);
    let names = sections
        .iter()
        .flat_map(|section| &section.rows)
        .map(|(name, _)| measure_text_width(name))
        .filter(|&length| length <= MAX_NAMES.min(width / 2))
        .max()
        .unwrap_or(0);
    // Two spaces on each side of the names.
    let indent = names + 4;
    for Section { heading, rows } in sections {
        out.push_str(&format!("\n{HEADING}{heading}:{HEADING:#}\n"));
        for (name, help) in rows {
            let length = measure_text_width(&name);
            out.push_str(&format!("  {NAME}{name}{NAME:#}"));
            let mut column = length + 2;
            for line in wrap(&help, width.saturating_sub(indent)) {
                if column + 2 > indent {
                    out.push('\n');
                    column = 0;
                }
                out.push_str(&" ".repeat(indent - column));
                out.push_str(&line);
                column = indent + measure_text_width(&line);
            }
            out.push('\n');
        }
    }
    out
}

/// Arguments, commands by group, options, then the options under each heading.
fn sections(command: &Command) -> Vec<Section> {
    let arguments = Section {
        heading: "Arguments".to_owned(),
        rows: command
            .get_positionals()
            .filter(|arg| !arg.is_hide_set())
            .map(|arg| (positional_name(arg), description(arg)))
            .collect(),
    };
    // Only the commands of `nmanga` itself are in groups.
    let groups = if command.get_name() == env!("CARGO_PKG_NAME") {
        GROUPS
    } else {
        &[]
    };
    let mut rest: Vec<&Command> = command
        .get_subcommands()
        .filter(|sub| !sub.is_hide_set())
        .collect();
    let mut commands = Vec::new();
    for (heading, names) in groups {
        let rows = names.iter().filter_map(|name| {
            let at = rest.iter().position(|sub| sub.get_name() == *name)?;
            Some(command_row(rest.remove(at)))
        });
        commands.push(Section {
            heading: (*heading).to_owned(),
            rows: rows.collect(),
        });
    }
    commands.push(Section {
        heading: "Commands".to_owned(),
        rows: rest.into_iter().map(command_row).collect(),
    });
    let mut options = vec![Section {
        heading: "Options".to_owned(),
        rows: Vec::new(),
    }];
    for arg in command.get_arguments() {
        if arg.is_positional() || arg.is_hide_set() {
            continue;
        }
        let heading = arg.get_help_heading().unwrap_or("Options");
        let row = (option_name(arg), description(arg));
        match options
            .iter_mut()
            .find(|section| section.heading == heading)
        {
            Some(section) => section.rows.push(row),
            None => options.push(Section {
                heading: heading.to_owned(),
                rows: vec![row],
            }),
        }
    }
    std::iter::once(arguments)
        .chain(commands)
        .chain(options)
        .filter(|section| !section.rows.is_empty())
        .collect()
}

fn command_row(command: &Command) -> (String, String) {
    let about = command.get_about().map(ToString::to_string);
    (command.get_name().to_owned(), about.unwrap_or_default())
}

fn value_names(arg: &Arg) -> Vec<String> {
    match arg.get_value_names() {
        Some(names) => names.iter().map(ToString::to_string).collect(),
        None => vec![arg.get_id().as_str().to_uppercase()],
    }
}

fn takes_many(arg: &Arg) -> bool {
    arg.get_num_args()
        .is_some_and(|range| range.max_values() > 1)
}

fn positional_name(arg: &Arg) -> String {
    let name = value_names(arg).join(" ");
    let dots = if takes_many(arg) { "..." } else { "" };
    if arg.is_required_set() {
        format!("<{name}>{dots}")
    } else {
        format!("[{name}]{dots}")
    }
}

/// Such as `<FOLDER_PATH>` or `-vol, --volume <VOLUME>`.
pub fn argument_name(arg: &Arg) -> String {
    if arg.is_positional() {
        positional_name(arg)
    } else {
        option_name(arg)
    }
}

/// The help text alone.
pub fn summary(arg: &Arg) -> String {
    let help = arg.get_help().or_else(|| arg.get_long_help());
    help.map(ToString::to_string).unwrap_or_default()
}

/// Such as `-vol, --volume <VOLUME>`.
fn option_name(arg: &Arg) -> String {
    let aliases = arg.get_all_aliases().unwrap_or_default();
    let short = arg.get_short().map(|short| format!("-{short}"));
    let mut name = aliases
        .iter()
        .map(|alias| format!("-{alias}"))
        .chain(short)
        .chain(arg.get_long().map(|long| format!("--{long}")))
        .collect::<Vec<_>>()
        .join(", ");
    if arg.get_action().takes_values() {
        for value in value_names(arg) {
            name.push_str(&format!(" <{value}>"));
        }
        if takes_many(arg) {
            name.push_str("...");
        }
    }
    name
}

/// The help text, then the default, the choices and whether it is required.
fn description(arg: &Arg) -> String {
    let mut parts = vec![summary(arg)];
    parts.retain(|part| !part.is_empty());
    if arg.get_action().takes_values() {
        let defaults = arg
            .get_default_values()
            .iter()
            .map(|value| value.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ");
        if !defaults.is_empty() && !arg.is_hide_default_value_set() {
            // A default can come from the config file.
            let defaults = sanitize(&defaults).replace('\n', " ");
            parts.push(format!("[default: {defaults}]"));
        }
        let choices: Vec<String> = arg
            .get_possible_values()
            .iter()
            .filter(|value| !value.is_hide_set())
            .map(|value| value.get_name().to_owned())
            .collect();
        if !choices.is_empty() && !arg.is_hide_possible_values_set() {
            parts.push(format!("[possible values: {}]", choices.join(", ")));
        }
    }
    if arg.is_required_set() && !arg.is_positional() {
        parts.push("[required]".to_owned());
    }
    parts.join(" ")
}

/// Breaks `text` at spaces. A word longer than `width` stays whole.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            if !line.is_empty() {
                if measure_text_width(&line) + 1 + measure_text_width(word) > width {
                    lines.push(std::mem::take(&mut line));
                } else {
                    line.push(' ');
                }
            }
            line.push_str(word);
        }
        lines.push(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use clap::ArgAction;
    use clap::builder::PossibleValuesParser;

    use super::*;

    fn command() -> Command {
        Command::new("pack")
            .about(
                "Pack a release to an archive. This sentence is long enough to need a second line.",
            )
            .disable_help_subcommand(true)
            .arg(
                Arg::new("path")
                    .value_name("FOLDER_PATH")
                    .help("The folder with the pages")
                    .required(true),
            )
            .arg(
                Arg::new("rest")
                    .value_name("REST")
                    .help("More of them")
                    .num_args(1..),
            )
            .arg(
                Arg::new("volume")
                    .long("volume")
                    .alias("vol")
                    .value_name("VOLUME")
                    .help("The volume of the series release, supports omnibus range like `1-2`")
                    .help_heading("Release Options"),
            )
            .arg(
                Arg::new("title")
                    .short('t')
                    .long("title")
                    .value_name("TITLE")
                    .help("The title of the series")
                    .required(true)
                    .help_heading("Release Options"),
            )
            .arg(
                Arg::new("mode")
                    .short('m')
                    .long("mode")
                    .value_name("MODE")
                    .help("The output mode")
                    .value_parser(PossibleValuesParser::new(["cbz", "cb7"]))
                    .default_value("cbz"),
            )
            .arg(
                Arg::new("force")
                    .short('f')
                    .long("force")
                    .action(ArgAction::SetTrue)
                    .help("Overwrite {files}"),
            )
            .arg(
                Arg::new("long")
                    .long("a-very-long-option-name-indeed")
                    .alias("avl")
                    .value_name("SOMETHING")
                    .help("Its help goes below"),
            )
            .arg(Arg::new("secret").long("secret").hide(true))
            .subcommand(Command::new("check").about("Check it"))
    }

    const EXPECTED: &str = "\
Pack a release to an archive. This sentence is long enough
to need a second line.

Usage: pack [OPTIONS] --title <TITLE> <FOLDER_PATH> [REST]... [COMMAND]

Arguments:
  <FOLDER_PATH>            The folder with the pages
  [REST]...                More of them

Commands:
  check                    Check it

Options:
  -m, --mode <MODE>        The output mode [default: cbz]
                           [possible values: cbz, cb7]
  -f, --force              Overwrite {files}
  -avl, --a-very-long-option-name-indeed <SOMETHING>
                           Its help goes below
  -h, --help               Print help

Release Options:
  -vol, --volume <VOLUME>  The volume of the series release,
                           supports omnibus range like `1-2`
  -t, --title <TITLE>      The title of the series
                           [required]
";

    fn help(command: Command, path: &[&str], width: usize) -> String {
        let mut command = install(command, width);
        let mut current = &mut command;
        for name in path {
            current = current.find_subcommand_mut(name).unwrap();
        }
        current.render_help().to_string()
    }

    #[test]
    fn everything_at_60_columns() {
        assert_eq!(help(command(), &[], 60), EXPECTED);
    }

    #[test]
    fn nested_subcommands_show_their_full_name() {
        let command = Command::new("nmanga")
            .subcommand(Command::new("calc").subcommand(Command::new("dpi").about("Work it out")));
        let text = help(command, &["calc", "dpi"], 80);
        assert_eq!(
            text,
            "Work it out\n\nUsage: nmanga calc dpi\n\nOptions:\n  -h, --help  Print help\n"
        );
    }
}
