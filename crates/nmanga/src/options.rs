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
use nmanga_core::number::{Number, Volume};

use crate::settings::defaults;

const RELEASE: &str = "Release Options";
const ARCHIVE: &str = "Archive Options";
const PERFORMANCE: &str = "Performance Options";
const OUTPUT: &str = "Output Options";
const INPUT: &str = "Input Options";

/// Name, tag in image names, tag in archive names, and what it is.
pub const PUBLICATION_TYPES: [(&str, &str, &str, &str); 8] = [
    (
        "digital",
        "dig",
        "Digital",
        "Digital manga release from Amazon, etc.",
    ),
    (
        "magazine",
        "mag",
        "c2c",
        "Magazine release, can be used for scanlation batch.",
    ),
    (
        "scan",
        "c2c",
        "c2c",
        "Scanned manga release, physical turned to digital.",
    ),
    (
        "web",
        "web",
        "Digital",
        "Webcomic release, from many kind of website that are not using volume format.",
    ),
    (
        "digital-raw",
        "raw-d",
        "Digital",
        "Digital raw release, from Amazon.co.jp, etc.",
    ),
    (
        "magazine-raw",
        "raw-m",
        "c2c",
        "Magazine raw release, can be used for scanlation batch.",
    ),
    ("mix", "mix", "Digital", "Mixed release format"),
    (
        "none",
        "",
        "Digital",
        "No publication type used in image filename, Digital in archive filename",
    ),
];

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

fn output_folder() -> impl TypedValueParser<Value = PathBuf> {
    PathBufValueParser::new().try_map(|path| {
        if path.is_file() {
            Err("this is a file, not a folder")
        } else {
            Ok(path)
        }
    })
}

fn output_file() -> impl TypedValueParser<Value = PathBuf> {
    PathBufValueParser::new().try_map(|path| {
        if path.is_dir() {
            Err("this is a folder, not a file")
        } else {
            Ok(path)
        }
    })
}

fn publication_types() -> PossibleValuesParser {
    PossibleValuesParser::new(PUBLICATION_TYPES.map(|(name, ..)| name))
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
        value_name = "TITLE",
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
        value_name = "TITLE",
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
        value_name = "PUBLISHER",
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
        value_name = "VOLUME",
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
        value_name = "CHAPTER",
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
        value_name = "YEAR",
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
        value_name = "PUBLICATION_TYPE",
        value_parser = publication_types(),
        default_value = defaults().release_publication_type.as_str(),
        help_heading = RELEASE
    )]
    pub publication_type: String,
}

// `PublicationTypeArg` with the default for chapter releases.
#[derive(Debug, Args)]
pub struct ChapterPublicationTypeArg {
    /// The publication type for this series, use none to remove it from image filename
    #[arg(
        long,
        alias = "pt",
        value_name = "PUBLICATION_TYPE",
        value_parser = publication_types(),
        default_value = defaults().release_chapter_publication_type.as_str(),
        help_heading = RELEASE
    )]
    pub publication_type: String,
}

#[derive(Debug, Args)]
pub struct BracketTypeArg {
    /// Bracket to use to surround the ripper name
    #[arg(
        long,
        alias = "br",
        value_name = "BRACKET_TYPE",
        value_parser = PossibleValuesParser::new(["square", "round", "curly"]),
        default_value = defaults().bracket_type.as_str(),
        help_heading = RELEASE
    )]
    pub bracket_type: String,
}

#[derive(Debug, Args)]
pub struct CreditArg {
    /// The ripper credit for this series
    #[arg(
        short,
        long,
        value_name = "CREDIT",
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
        value_name = "EMAIL",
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
        value_name = "REVISION",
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
        value_name = "EXTRA_META",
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
        value_name = "THREADS",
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
        value_name = "MODE",
        value_parser = PossibleValuesParser::new(["raw", "cbz", "cb7", "epub"]),
        default_value = "cbz",
        help_heading = ARCHIVE
    )]
    pub mode: String,
}

#[derive(Debug, Args)]
pub struct CompressionArg {
    /// The compression level to use for packing the archive (0-9)
    #[arg(
        long,
        alias = "cl",
        value_name = "LEVEL",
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
pub struct OutputFolderArg {
    /// The output directory/file to save the results
    #[arg(
        short,
        long,
        value_name = "OUTPUT",
        value_parser = output_folder(),
        help_heading = OUTPUT
    )]
    pub output: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct OutputFileArg {
    /// The output directory/file to save the results
    #[arg(
        short,
        long,
        value_name = "OUTPUT",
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
        assert_eq!(all.publication_type.publication_type, "web");
        assert_eq!(all.bracket_type.bracket_type, "curly");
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
