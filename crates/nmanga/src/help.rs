//! Help drawn like the one of the Python version, which `clap` cannot do.
//!
//! It also shows the multi-letter flags, which `clap` only knows as hidden aliases.

use anstyle::{AnsiColor, Style};
use clap::{Arg, Command};
use console::measure_text_width;

use crate::commands::GROUPS;
use crate::console::sanitize;

const LABEL: Style = AnsiColor::Yellow.on_default().bold();
const PLACEHOLDER: Style = AnsiColor::Magenta.on_default().bold();
const SHORT: Style = AnsiColor::Green.on_default().bold().italic();
pub const LONG: Style = AnsiColor::Cyan.on_default().bold();
const VALUE: Style = AnsiColor::Yellow.on_default().bold();
const SEPARATOR: Style = AnsiColor::Yellow.on_default().bold().dimmed();
const ABOUT_GROUP: Style = AnsiColor::Yellow.on_default().italic();
const REQUIRED: Style = AnsiColor::Red.on_default();
const BOLD: Style = Style::new().bold();
const DIM: Style = Style::new().dimmed();
const PLAIN: Style = Style::new();

/// The heading of options that only exist for old scripts.
pub const DEPRECATED: &str = "Deprecated Options";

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

fn render(command: &Command, width: usize) -> String {
    let mut out = format!(" {}\n", usage(command));
    if let Some(about) = command.get_long_about().or_else(|| command.get_about()) {
        out.push('\n');
        for line in lay_out(&words(PLAIN, &about.to_string()), width - 1) {
            out.push_str(&format!(" {}\n", line.text));
        }
    }
    for section in sections(command) {
        let rule = "═".repeat(width.saturating_sub(section.heading.chars().count() + 5));
        out.push_str(&format!(
            "\n {DIM}═{DIM:#} {BOLD}{}{BOLD:#} {DIM}{rule}{DIM:#}\n",
            section.heading
        ));
        for line in lay_out(&words(ABOUT_GROUP, section.about), width - 1) {
            out.push_str(&format!(" {}\n", line.text));
        }
        out.push_str(&table(&section.rows, width));
    }
    out
}

/// Such as `Usage: nmanga pack [OPTIONS] FOLDER_PATH`.
pub fn usage(command: &Command) -> String {
    let name = command.get_bin_name().unwrap_or(command.get_name());
    let placeholder = |text: &str| format!("{PLACEHOLDER}{text}{PLACEHOLDER:#}");
    let mut parts = vec![
        format!("{LABEL}Usage:{LABEL:#}"),
        format!("{BOLD}{name}{BOLD:#}"),
        format!("[{}]", placeholder("OPTIONS")),
    ];
    for arg in command.get_positionals().filter(|arg| !arg.is_hide_set()) {
        let name = placeholder(&value_name(arg));
        let dots = if takes_many(arg) { "..." } else { "" };
        parts.push(if arg.is_required_set() {
            format!("{name}{dots}")
        } else {
            format!("[{name}]{dots}")
        });
    }
    if command.has_subcommands() {
        parts.push(placeholder("COMMAND"));
        parts.push(format!("[{}]...", placeholder("ARGS")));
    }
    parts.join(" ")
}

/// The rows of the help for `args`, for messages. That they are required is not marked.
pub fn explain(args: &[&Arg], width: usize) -> String {
    let rows: Vec<Row> = args
        .iter()
        .map(|arg| argument_row(&(*arg).clone().required(false)))
        .collect();
    table(&rows, width)
}

/// The spellings of an argument, such as `-vol` and `--volume`, or `FOLDER_PATH`.
pub fn spellings(arg: &Arg) -> Vec<(Style, String)> {
    if arg.is_positional() {
        return vec![(LONG, value_name(arg))];
    }
    let aliases = arg.get_all_aliases().unwrap_or_default();
    aliases
        .iter()
        .map(|alias| (SHORT, format!("-{alias}")))
        .chain(arg.get_short().map(|short| (SHORT, format!("-{short}"))))
        .chain(arg.get_long().map(|long| (LONG, format!("--{long}"))))
        .collect()
}

/// What goes between a piece of text and the one before it.
#[derive(Clone, Copy, PartialEq)]
enum Join {
    /// A space, or a new line where the space would be.
    Space,
    /// Nothing, or a new line.
    Break,
    /// Nothing, ever.
    Glue,
}

struct Piece {
    style: Style,
    text: String,
    join: Join,
}

impl Piece {
    fn new(style: Style, text: impl Into<String>, join: Join) -> Self {
        let text = text.into();
        Self { style, text, join }
    }
}

struct Line {
    text: String,
    width: usize,
}

fn words(style: Style, text: &str) -> Vec<Piece> {
    let words = text.split_whitespace();
    words
        .map(|word| Piece::new(style, word, Join::Space))
        .collect()
}

/// Breaks pieces into lines. One that is wider than `width` stays whole.
fn lay_out(pieces: &[Piece], width: usize) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    for (at, piece) in pieces.iter().enumerate() {
        // Whatever is glued to this one has to fit as well.
        let glued = pieces[at + 1..]
            .iter()
            .take_while(|next| next.join == Join::Glue);
        let needed: usize = std::iter::once(piece)
            .chain(glued)
            .map(|piece| measure_text_width(&piece.text))
            .sum();
        let space = usize::from(piece.join == Join::Space);
        let style = piece.style;
        let text = format!("{style}{}{style:#}", piece.text);
        let length = measure_text_width(&piece.text);
        match lines.last_mut() {
            Some(line) if piece.join == Join::Glue || line.width + space + needed <= width => {
                line.text.push_str(&" ".repeat(space));
                line.text.push_str(&text);
                line.width += space + length;
            }
            _ => lines.push(Line {
                text,
                width: length,
            }),
        }
    }
    lines
}

struct Row {
    required: bool,
    name: Vec<Piece>,
    value: Vec<Piece>,
    help: Vec<Piece>,
}

struct Section {
    heading: String,
    about: &'static str,
    rows: Vec<Row>,
}

/// Columns for what is required, the name, the value and the help. Each table has its own widths.
fn table(rows: &[Row], width: usize) -> String {
    /// The narrowest the help gets. Below that it goes under the name.
    const MIN_HELP: usize = 24;
    /// Between two columns.
    const GAP: usize = 2;

    let widest = |cells: &[Vec<Line>]| {
        let widths = cells.iter().flatten().map(|line| line.width);
        widths.max().unwrap_or(0)
    };
    let marker = if rows.iter().any(|row| row.required) {
        1 + GAP
    } else {
        0
    };
    let names: Vec<Vec<Line>> = rows
        .iter()
        .map(|row| lay_out(&row.name, usize::MAX))
        .collect();
    let name_width = widest(&names);
    let room = width.saturating_sub(1 + marker + name_width + GAP);
    // The value may take half of what is left, as the help needs the space more.
    let values: Vec<Vec<Line>> = rows
        .iter()
        .map(|row| lay_out(&row.value, (room / 2).max(12)))
        .collect();
    let value_width = match widest(&values) {
        0 => 0,
        widest => widest + GAP,
    };
    let help_width = room.saturating_sub(value_width);
    let below = help_width < MIN_HELP;
    let help_width = if below { width - 8 } else { help_width };

    let mut out = String::new();
    let cell = |lines: &[Line], at: usize, width: usize| {
        let (text, used) = match lines.get(at) {
            Some(line) => (line.text.as_str(), line.width),
            None => ("", 0),
        };
        format!("{text}{}", " ".repeat(width.saturating_sub(used)))
    };
    for ((row, name), value) in rows.iter().zip(&names).zip(&values) {
        let help = lay_out(&row.help, help_width);
        let beside = if below { &[] } else { &help[..] };
        for at in 0..value.len().max(beside.len()).max(1) {
            let mark = match (marker, at) {
                (0, _) => String::new(),
                (_, 0) if row.required => format!("{REQUIRED}#{REQUIRED:#}  "),
                _ => " ".repeat(marker),
            };
            let line = format!(
                " {mark}{}{}{}",
                cell(name, at, name_width + GAP),
                cell(value, at, value_width),
                cell(beside, at, 0)
            );
            out.push_str(line.trim_end());
            out.push('\n');
        }
        if below {
            for line in &help {
                out.push_str(&format!("       {}\n", line.text));
            }
        }
    }
    out
}

/// The options under each heading, the arguments, the other options, then the commands by group.
fn sections(command: &Command) -> Vec<Section> {
    let section = |heading: &str, about, rows| Section {
        heading: heading.to_owned(),
        about,
        rows,
    };
    let mut headed: Vec<Section> = Vec::new();
    let mut plain = Vec::new();
    for arg in command.get_arguments() {
        if arg.is_positional() || arg.is_hide_set() {
            continue;
        }
        let long = arg.get_long().unwrap_or_default();
        let has = |long: &str| {
            command
                .get_arguments()
                .any(|arg| arg.get_long() == Some(long))
        };
        // `--tag/--no-tag` is one row.
        if long.strip_prefix("no-").is_some_and(has) {
            continue;
        }
        let mut row = argument_row(arg);
        let opposite = format!("no-{long}");
        if has(&opposite) {
            row.name.push(Piece::new(PLAIN, "/", Join::Glue));
            row.name
                .push(Piece::new(LONG, format!("--{opposite}"), Join::Glue));
        }
        let Some(heading) = arg.get_help_heading() else {
            plain.push(row);
            continue;
        };
        match headed.iter_mut().find(|other| other.heading == heading) {
            Some(section) => section.rows.push(row),
            None => headed.push(section(heading, "", vec![row])),
        }
    }
    let arguments = command
        .get_positionals()
        .filter(|arg| !arg.is_hide_set())
        .map(argument_row)
        .collect();
    let mut all = headed;
    all.push(section("Arguments", "", arguments));
    all.push(section("Options", "", plain));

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
    for (heading, about, names) in groups {
        let rows = names.iter().filter_map(|name| {
            let at = rest.iter().position(|sub| sub.get_name() == *name)?;
            Some(command_row(rest.remove(at)))
        });
        all.push(section(heading, about, rows.collect()));
    }
    let rest = rest.into_iter().map(command_row).collect();
    all.push(section("Commands", "", rest));
    all.retain(|section| !section.rows.is_empty());
    all
}

fn command_row(command: &Command) -> Row {
    let about = command.get_about().map(ToString::to_string);
    Row {
        required: false,
        name: vec![Piece::new(LONG, command.get_name(), Join::Space)],
        value: Vec::new(),
        help: words(PLAIN, &about.unwrap_or_default()),
    }
}

fn argument_row(arg: &Arg) -> Row {
    let mut name = Vec::new();
    for (style, text) in spellings(arg) {
        if !name.is_empty() {
            name.push(Piece::new(PLAIN, ",", Join::Glue));
        }
        name.push(Piece::new(style, text, Join::Glue));
    }
    Row {
        required: arg.is_required_set(),
        name,
        value: if arg.is_positional() {
            Vec::new()
        } else {
            value(arg)
        },
        help: description(arg),
    }
}

fn value_name(arg: &Arg) -> String {
    match arg.get_value_names() {
        Some(names) => names.join(" "),
        None => arg.get_id().as_str().to_uppercase(),
    }
}

fn takes_many(arg: &Arg) -> bool {
    arg.get_num_args()
        .is_some_and(|range| range.max_values() > 1)
}

/// What an option takes: its choices as `[cbz|cb7]`, or the name of its value.
fn value(arg: &Arg) -> Vec<Piece> {
    if !arg.get_action().takes_values() {
        return Vec::new();
    }
    let choices: Vec<String> = arg
        .get_possible_values()
        .iter()
        .filter(|value| !value.is_hide_set())
        .map(|value| value.get_name().to_owned())
        .collect();
    let has_choices = !choices.is_empty() && !arg.is_hide_possible_values_set();
    let text = if has_choices {
        choices.join("|")
    } else {
        value_name(arg)
    };

    let mut pieces = Vec::new();
    if has_choices {
        pieces.push(Piece::new(SEPARATOR, "[", Join::Break));
    }
    for (at, part) in text.split('|').enumerate() {
        if at > 0 {
            pieces.push(Piece::new(SEPARATOR, "|", Join::Glue));
        }
        let join = if at == 0 { Join::Glue } else { Join::Break };
        pieces.push(Piece::new(VALUE, part, join));
    }
    if has_choices {
        pieces.push(Piece::new(SEPARATOR, "]", Join::Glue));
    }
    if takes_many(arg) {
        pieces.push(Piece::new(PLAIN, "...", Join::Glue));
    }
    pieces
}

/// The help text, then the default or that it is required.
fn description(arg: &Arg) -> Vec<Piece> {
    let help = arg.get_help().or_else(|| arg.get_long_help());
    let help = match arg.get_id().as_str() {
        // `clap` adds this one itself.
        "help" => "Show this message and exit".to_owned(),
        _ => help.map(ToString::to_string).unwrap_or_default(),
    };
    let mut pieces = words(PLAIN, &help);
    let defaults = arg
        .get_default_values()
        .iter()
        .map(|value| value.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ");
    if arg.get_action().takes_values() && !defaults.is_empty() && !arg.is_hide_default_value_set() {
        // A default can come from the config file.
        pieces.extend(words(DIM, &format!("(Default: {})", sanitize(&defaults))));
    }
    if arg.get_help_heading() == Some(DEPRECATED) {
        let style = AnsiColor::Blue.on_default().dimmed();
        pieces.push(Piece::new(style, "(Deprecated)", Join::Space));
    }
    if arg.is_required_set() {
        pieces.push(Piece::new(REQUIRED.dimmed(), "(Required)", Join::Space));
    }
    pieces
}

#[cfg(test)]
mod tests {
    use clap::ArgAction;
    use clap::builder::PossibleValuesParser;

    use super::*;

    fn command() -> Command {
        let option = |name: &'static str| Arg::new(name).long(name).value_name("TEXT");
        Command::new("pack")
            .about("Pack a release to an archive. Long enough to need another line in the help.")
            .disable_help_subcommand(true)
            .arg(
                Arg::new("path")
                    .value_name("FOLDER_PATH")
                    .help("The folder with the pages")
                    .required(true),
            )
            .arg(Arg::new("rest").value_name("REST").num_args(1..))
            .arg(
                option("volume")
                    .alias("vol")
                    .value_name("INTEGER|RANGE (e.g. 1-2)")
                    .help("The volume of the series release, supports omnibus range like `1-2`")
                    .help_heading("Release Options"),
            )
            .arg(
                option("title")
                    .short('t')
                    .help("The title of the series")
                    .required(true)
                    .help_heading("Release Options"),
            )
            .arg(
                option("mode")
                    .short('m')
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
            .arg(option("tag").action(ArgAction::SetTrue).help("Tag it"))
            .arg(option("no-tag").action(ArgAction::SetTrue))
            .arg(option("secret").hide(true))
            .subcommand(Command::new("check").about("Check it"))
    }

    const EXPECTED: &str = " Usage: pack [OPTIONS] FOLDER_PATH [REST]... COMMAND [ARGS]...

 Pack a release to an archive. Long enough to need another line in the
 help.

 ═ Release Options ══════════════════════════════════════════════════
    -vol,--volume  INTEGER|RANGE (e.g. 1-2)  The volume of the series
                                             release, supports omnibus
                                             range like `1-2`
 #  -t,--title     TEXT                      The title of the series
                                             (Required)

 ═ Arguments ════════════════════════════════════════════════════════
 #  FOLDER_PATH  The folder with the pages (Required)
    REST

 ═ Options ══════════════════════════════════════════════════════════
 -m,--mode       [cbz|cb7]  The output mode (Default: cbz)
 -f,--force                 Overwrite {files}
 --tag/--no-tag             Tag it
 -h,--help                  Show this message and exit

 ═ Commands ═════════════════════════════════════════════════════════
 check  Check it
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
    fn everything_at_70_columns() {
        assert_eq!(help(command(), &[], 70), EXPECTED);
    }

    #[test]
    fn choices_wrap_and_help_goes_below_when_narrow() {
        let text = help(command(), &[], 40);
        // The usage line is never broken, so that it can be copied.
        assert!(
            text.lines()
                .skip(1)
                .all(|line| measure_text_width(line) <= 44),
            "{text}"
        );
        assert!(
            text.contains("TEXT\n       The title of the series"),
            "{text}"
        );

        let choices = ["digital", "magazine", "digital-raw", "none"];
        let arg = Arg::new("type")
            .long("type")
            .value_parser(PossibleValuesParser::new(choices));
        let lines: Vec<String> = lay_out(&value(&arg), 18)
            .into_iter()
            .map(|line| anstream::adapter::strip_str(&line.text).to_string())
            .collect();
        assert_eq!(lines, ["[digital|magazine|", "digital-raw|none]"]);
    }

    #[test]
    fn nested_subcommands_show_their_full_name() {
        let command = Command::new("tool")
            .subcommand(Command::new("calc").subcommand(Command::new("dpi").about("Work it out")));
        let text = help(command, &["calc", "dpi"], 40);
        assert!(
            text.starts_with(" Usage: tool calc dpi [OPTIONS]\n\n Work it out\n\n ═ Options ═"),
            "{text}"
        );
    }
}
