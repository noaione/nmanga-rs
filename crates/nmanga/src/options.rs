//! Options shared between commands, from `cli/options.py`.
//!
//! Each is its own group, for a command to `#[command(flatten)]` in the order its help should
//! list them. The groups have no doc comments, because `clap` would use one as the description
//! of the command.

use std::io;
use std::path::PathBuf;
use std::thread::available_parallelism;

use clap::Args;
use clap::builder::{PathBufValueParser, PossibleValuesParser, TypedValueParser};
use nmanga_core::export::ExportFormat;
use nmanga_core::naming::{BracketType, MANGA_PUBLICATION_TYPES, MangaPublication};
use nmanga_core::number::{Number, Volume};

use crate::settings::defaults;

const RELEASE: &str = "Release Options";
const ARCHIVE: &str = "Archive Options";
const PERFORMANCE: &str = "Performance Options";
const OUTPUT: &str = "Output Options";
const INPUT: &str = "Input Options";

/// Four threads are left free on a machine with more than eight, half of them on a smaller one.
pub fn default_threads() -> u32 {
    let total = available_parallelism().map_or(1, |total| total.get());
    let threads = if total > 8 { total - 4 } else { total / 2 };
    u32::try_from(threads.max(1)).unwrap_or(u32::MAX)
}

/// Makes a path absolute, as `resolve_path` does in the Python version.
fn resolve(path: PathBuf) -> io::Result<PathBuf> {
    std::fs::metadata(&path)?;
    // `canonicalize` gives `\\?\` paths on Windows, which other programs may not read.
    if cfg!(windows) {
        std::path::absolute(path)
    } else {
        path.canonicalize()
    }
}

pub fn existing_path() -> impl TypedValueParser<Value = PathBuf> {
    PathBufValueParser::new().try_map(resolve)
}

pub fn existing_folder() -> impl TypedValueParser<Value = PathBuf> {
    PathBufValueParser::new().try_map(|path| match resolve(path)? {
        path if path.is_dir() => Ok(path),
        _ => Err(io::Error::other("not a folder")),
    })
}

pub fn existing_file() -> impl TypedValueParser<Value = PathBuf> {
    PathBufValueParser::new().try_map(|path| match resolve(path)? {
        path if path.is_file() => Ok(path),
        _ => Err(io::Error::other("not a file")),
    })
}

pub(crate) fn output_folder() -> impl TypedValueParser<Value = PathBuf> {
    PathBufValueParser::new().try_map(|path| {
        if path.is_file() {
            Err("this is a file, not a folder")
        } else {
            Ok(path)
        }
    })
}

pub(crate) fn output_file() -> impl TypedValueParser<Value = PathBuf> {
    PathBufValueParser::new().try_map(|path| {
        if path.is_dir() {
            Err("this is a folder, not a file")
        } else {
            Ok(path)
        }
    })
}

/// Takes one of the words in `choices`, and gives what it stands for.
pub(crate) fn one_of<T: Clone + Send + Sync + 'static, const N: usize>(
    choices: [(&'static str, T); N],
) -> impl TypedValueParser<Value = T> {
    PossibleValuesParser::new(choices.each_ref().map(|(word, _)| *word)).try_map(move |picked| {
        let found = choices
            .iter()
            .find(|(word, _)| word.eq_ignore_ascii_case(&picked));
        found.map(|(_, value)| value.clone()).ok_or("unknown value")
    })
}

/// A number from 0 to 100.
pub(crate) fn percentage(text: &str) -> Result<f64, &'static str> {
    text.parse()
        .ok()
        .filter(|percentage| (0.0..=100.0).contains(percentage))
        .ok_or("not a number from 0 to 100")
}

fn publication_types() -> impl TypedValueParser<Value = &'static MangaPublication> {
    one_of(
        MANGA_PUBLICATION_TYPES
            .each_ref()
            .map(|kind| (kind.name, kind)),
    )
}

#[derive(Debug, Args)]
pub struct PathOrArchiveArg {
    #[arg(value_name = "PATH_OR_ARCHIVE_FILE", value_parser = existing_path())]
    pub path: PathBuf,
}

#[derive(Debug, Args)]
pub struct FolderArg {
    #[arg(value_name = "FOLDER_PATH", value_parser = existing_folder())]
    pub path: PathBuf,
}

#[derive(Debug, Args)]
pub struct ArchiveArg {
    #[arg(value_name = "ARCHIVE_FILE", value_parser = existing_file())]
    pub path: PathBuf,
}

#[derive(Debug, Args)]
pub struct TitleArg {
    /// The title of the series
    #[arg(
        short,
        long,
        value_name = "TEXT",
        allow_hyphen_values = true,
        help_heading = RELEASE
    )]
    pub title: String,
}

#[derive(Debug, Args)]
pub struct OptionalTitleArg {
    /// The title of the series
    #[arg(
        short,
        long,
        value_name = "TEXT",
        allow_hyphen_values = true,
        help_heading = RELEASE
    )]
    pub title: Option<String>,
}

#[derive(Debug, Args)]
pub struct PublisherArg {
    /// The publisher of the series
    #[arg(
        long,
        alias = "pub",
        value_name = "TEXT",
        allow_hyphen_values = true,
        help_heading = RELEASE
    )]
    pub publisher: String,
}

#[derive(Debug, Args)]
pub struct VolumeArg {
    /// The volume of the series release, supports omnibus range like `1-2`
    #[arg(
        long,
        alias = "vol",
        value_name = "INTEGER|FLOAT|RANGE (e.g. 1-2)",
        allow_negative_numbers = true,
        help_heading = RELEASE
    )]
    pub volume: Option<Volume>,
}

#[derive(Debug, Args)]
pub struct ChapterArg {
    /// The chapter of the series release
    #[arg(
        long,
        alias = "ch",
        value_name = "INT_OR_FLOAT",
        allow_negative_numbers = true,
        help_heading = RELEASE
    )]
    pub chapter: Option<Number>,
}

#[derive(Debug, Args)]
pub struct YearArg {
    /// The year of the series release
    #[arg(
        short,
        long,
        value_name = "INTEGER",
        allow_negative_numbers = true,
        help_heading = RELEASE
    )]
    pub year: Option<u32>,
}

#[derive(Debug, Args)]
pub struct PublicationTypeArg {
    /// The publication type for this series, use none to remove it from image filename
    #[arg(
        long,
        alias = "pt",
        value_parser = publication_types(),
        default_value = defaults().release_publication_type.as_str(),
        help_heading = RELEASE
    )]
    pub publication_type: &'static MangaPublication,
}

// `PublicationTypeArg` with the default for chapter releases.
#[derive(Debug, Args)]
pub struct ChapterPublicationTypeArg {
    /// The publication type for this series, use none to remove it from image filename
    #[arg(
        long,
        alias = "pt",
        value_parser = publication_types(),
        default_value = defaults().release_chapter_publication_type.as_str(),
        help_heading = RELEASE
    )]
    pub publication_type: &'static MangaPublication,
}

#[derive(Debug, Args)]
pub struct BracketTypeArg {
    /// Bracket to use to surround the ripper name
    #[arg(
        long,
        alias = "br",
        value_parser = one_of([
            ("square", BracketType::Square),
            ("round", BracketType::Round),
            ("curly", BracketType::Curly),
        ]),
        default_value = defaults().bracket_type.as_str(),
        help_heading = RELEASE
    )]
    pub bracket_type: BracketType,
}

#[derive(Debug, Args)]
pub struct CreditArg {
    /// The ripper credit for this series
    #[arg(
        short,
        long,
        value_name = "TEXT",
        allow_hyphen_values = true,
        default_value = defaults().ripper_credit.as_str(),
        help_heading = RELEASE
    )]
    pub credit: String,
}

#[derive(Debug, Args)]
pub struct EmailArg {
    /// The ripper email for this series
    #[arg(
        short,
        long,
        value_name = "TEXT",
        allow_hyphen_values = true,
        default_value = defaults().ripper_email.as_str(),
        help_heading = RELEASE
    )]
    pub email: String,
}

#[derive(Debug, Args)]
pub struct RevisionArg {
    /// The revision of the release, if the number 1 provided it will not put in the filename
    #[arg(
        short,
        long,
        value_name = "INTEGER RANGE x>=1",
        value_parser = clap::value_parser!(u32).range(1..),
        allow_negative_numbers = true,
        default_value_t = 1,
        help_heading = RELEASE
    )]
    pub revision: u32,
}

#[derive(Debug, Args)]
pub struct ExtraMetaArg {
    /// Extra metadata to add to the pack filename
    #[arg(
        long,
        alias = "ex",
        value_name = "TEXT",
        allow_hyphen_values = true,
        help_heading = RELEASE
    )]
    pub extra_meta: Option<String>,
}

#[derive(Debug, Args)]
pub struct OneshotArg {
    /// Mark the series as oneshot, this will not add volume to the filename
    #[arg(long, alias = "oshot", help_heading = RELEASE)]
    pub is_oneshot: bool,
}

// `-th`, for the commands where `-t` is the title.
#[derive(Debug, Args)]
pub struct ThreadsArg {
    /// How many pages to process at once
    #[arg(
        long,
        alias = "th",
        value_name = "INTEGER RANGE x>=1",
        value_parser = clap::value_parser!(u32).range(1..),
        allow_negative_numbers = true,
        default_value_t = default_threads(),
        help_heading = PERFORMANCE
    )]
    pub threads: u32,
}

#[derive(Debug, Args)]
pub struct ShortThreadsArg {
    /// How many pages to process at once
    #[arg(
        short,
        long,
        value_name = "INTEGER RANGE x>=1",
        value_parser = clap::value_parser!(u32).range(1..),
        allow_negative_numbers = true,
        default_value_t = default_threads(),
        help_heading = PERFORMANCE
    )]
    pub threads: u32,
}

#[derive(Debug, Args)]
pub struct OutputModeArg {
    /// The output mode for the archive packing
    #[arg(
        short,
        long,
        value_parser = one_of([
            ("cbz", ExportFormat::Cbz),
            ("cb7", ExportFormat::Cb7),
            ("epub", ExportFormat::Epub),
        ]),
        default_value = "cbz",
        help_heading = ARCHIVE
    )]
    pub mode: ExportFormat,
}

#[derive(Debug, Args)]
pub struct CompressionArg {
    /// The compression level to use for packing the archive (0-9)
    #[arg(
        long,
        alias = "cl",
        value_name = "INTEGER RANGE 0<=x<=9",
        value_parser = clap::value_parser!(u8).range(0..=9),
        allow_negative_numbers = true,
        default_value_t = 7,
        help_heading = ARCHIVE
    )]
    pub compression_level: u8,
}

#[derive(Debug, Args)]
pub struct ForceArg {
    /// Force overwrite or move existing files
    #[arg(short, long, help_heading = INPUT)]
    pub force: bool,
}

#[derive(Debug, Args)]
pub struct RecursiveArg {
    /// Do each folder inside of the folder instead of the folder itself
    #[arg(short, long, help_heading = INPUT)]
    pub recursive: bool,
}

#[derive(Debug, Args)]
pub struct OutputFolderArg {
    /// The folder to save the results
    #[arg(
        short,
        long,
        value_name = "DIRECTORY",
        value_parser = output_folder(),
        help_heading = OUTPUT
    )]
    pub output: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct RequiredOutputFolderArg {
    /// The folder to save the results
    #[arg(
        short,
        long,
        value_name = "DIRECTORY",
        value_parser = output_folder(),
        help_heading = OUTPUT
    )]
    pub output: PathBuf,
}

#[derive(Debug, Args)]
pub struct OutputFileArg {
    /// The file to save the results
    #[arg(
        short,
        long,
        value_name = "FILE",
        value_parser = output_file(),
        help_heading = OUTPUT
    )]
    pub output: Option<PathBuf>,
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use clap::{CommandFactory, Parser};

    use super::*;
    use crate::shortflags::rewrite;

    // Every shared option that can sit on one command.
    #[derive(Debug, Parser)]
    struct All {
        #[command(flatten)]
        path: FolderArg,
        #[command(flatten)]
        title: TitleArg,
        #[command(flatten)]
        publisher: PublisherArg,
        #[command(flatten)]
        volume: VolumeArg,
        #[command(flatten)]
        chapter: ChapterArg,
        #[command(flatten)]
        year: YearArg,
        #[command(flatten)]
        publication_type: PublicationTypeArg,
        #[command(flatten)]
        bracket_type: BracketTypeArg,
        #[command(flatten)]
        credit: CreditArg,
        #[command(flatten)]
        email: EmailArg,
        #[command(flatten)]
        revision: RevisionArg,
        #[command(flatten)]
        extra_meta: ExtraMetaArg,
        #[command(flatten)]
        oneshot: OneshotArg,
        #[command(flatten)]
        threads: ThreadsArg,
        #[command(flatten)]
        mode: OutputModeArg,
        #[command(flatten)]
        compression: CompressionArg,
        #[command(flatten)]
        force: ForceArg,
        #[command(flatten)]
        output: OutputFolderArg,
    }

    #[test]
    fn the_python_spellings_work() {
        All::command().debug_assert();
        assert!(All::command().get_about().is_none());
        assert!(
            ChapterPublicationTypeArg::augment_args(clap::Command::new("x"))
                .get_about()
                .is_none()
        );
        let line = "x . -t T -pub P -vol=1-2 -ch 3.5 -y 2024 -pt web -br curly -c me -e a@b \
                    -r 2 -ex -x- -oshot -th 3 -m cb7 -cl 0 -f -o out";
        let args: Vec<OsString> = line.split_whitespace().map(Into::into).collect();
        let all = All::parse_from(rewrite(&All::command(), args));
        assert_eq!(all.publisher.publisher, "P");
        assert_eq!(all.volume.volume, Some("1-2".parse().unwrap()));
        assert_eq!(all.chapter.chapter, Some("3.5".parse().unwrap()));
        assert_eq!(all.publication_type.publication_type.name, "web");
        assert_eq!(all.bracket_type.bracket_type, BracketType::Curly);
        assert_eq!(all.mode.mode, ExportFormat::Cb7);
        assert_eq!(all.extra_meta.extra_meta.as_deref(), Some("-x-"));
        assert!(all.oneshot.is_oneshot);
        assert_eq!(all.threads.threads, 3);
        assert_eq!(all.compression.compression_level, 0);
    }

    #[test]
    fn completions_have_long_names_only() {
        for shell in [
            clap_complete::Shell::Bash,
            clap_complete::Shell::Zsh,
            clap_complete::Shell::Fish,
            clap_complete::Shell::PowerShell,
        ] {
            let mut script = Vec::new();
            clap_complete::generate(shell, &mut All::command(), "all", &mut script);
            let script = String::from_utf8(script).unwrap();
            assert!(script.contains("volume"), "{shell}");
            for hidden in ["--vol ", "--vol'", "--vol[", "-l vol ", "--pub ", "--pub'"] {
                assert!(!script.contains(hidden), "{shell}: {hidden}");
            }
        }
    }
}
