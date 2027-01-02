//! The node types: what each one takes, gives and can be set to, and a node whose parameters have
//! been checked.
//!
//! Each type is described once, here. The checks and the guide both go by these descriptions.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use nmanga_core::export::ExportFormat;
use nmanga_core::number::{PageSelection, parse_spread};
use nmanga_ebook::epub::{Font, FontSource, RenderOptions};
use nmanga_ebook::pdf::{BoxKind, CropTo, render};
use nmanga_image::codec::JxlTarget;
use nmanga_image::color::Model;
use nmanga_image::levels::{self, Levels, PeakOptions, PeakResult};
use nmanga_image::posterize::{
    AUTO_MAX_BLOCK_FC_PCT, AUTO_MAX_BLOCK_SMOOTH_MAE, BandingLimits, Method,
};
use nmanga_image::resize::{KERNELS, Mode, ResizeTarget};
use nmanga_image::spreads::{DetectOptions, DetectionParams};
use serde_json::Value;

/// What travels along a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Encoded files.
    Files,
    /// Decoded pixels.
    Images,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Files => "files",
            Self::Images => "images",
        }
    }
}

/// What the `from` of a node is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Takes {
    Nothing,
    /// One link of this kind, or of any. Files are decoded on the way into images.
    One(Option<Kind>),
    /// Several links of one kind.
    Many,
}

/// What leaves a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gives {
    Nothing,
    Kind(Kind),
    /// What came in.
    Same,
}

/// Where a window lists a node type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Load,
    Pages,
    Images,
    Files,
    Save,
}

impl Group {
    pub const ALL: [Self; 5] = [
        Self::Load,
        Self::Pages,
        Self::Images,
        Self::Files,
        Self::Save,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Load => "Load",
            Self::Pages => "Pages",
            Self::Images => "Images",
            Self::Files => "Files",
            Self::Save => "Save",
        }
    }
}

#[derive(Debug)]
pub struct NodeType {
    /// Its `type` in a file.
    pub name: &'static str,
    /// What a window calls it.
    pub title: &'static str,
    pub group: Group,
    pub help: &'static str,
    pub takes: Takes,
    /// The names of the outputs, if there are several.
    pub outputs: &'static [&'static str],
    pub gives: Gives,
    pub params: &'static [Param],
}

#[derive(Debug)]
pub struct Param {
    pub name: &'static str,
    pub kind: ParamKind,
    pub default: DefaultValue,
    pub help: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub enum ParamKind {
    Folder,
    File,
    /// Either a folder or a file (such as an archive).
    Path,
    Bool,
    /// A whole number in this range.
    Int(i64, i64),
    /// A whole number in this range, or this word.
    IntOr(i64, i64, &'static str),
    /// A number in this range.
    Float(f64, f64),
    /// A number above 0.
    Positive,
    /// A number above 0, or this word.
    PositiveOr(&'static str),
    /// One of these words, whatever its case.
    Choice(&'static [&'static str]),
    /// Such as `1,3-5,odd`.
    Pages,
    /// Such as `Literata; sans-serif=Inter.ttf`.
    Fonts,
    /// Any text.
    Text,
    /// Whole numbers with names.
    Options,
}

#[derive(Debug, Clone, Copy)]
pub enum DefaultValue {
    Required,
    /// Nothing, unless it is given.
    Unset,
    /// What the book says, which the text names. Without a book it is required.
    Book(&'static str),
    Bool(bool),
    Int(i64),
    Float(f64),
    Word(&'static str),
}

const fn param(
    name: &'static str,
    kind: ParamKind,
    default: DefaultValue,
    help: &'static str,
) -> Param {
    Param {
        name,
        kind,
        default,
        help,
    }
}

const fn flag(name: &'static str, on: bool, help: &'static str) -> Param {
    param(name, ParamKind::Bool, DefaultValue::Bool(on), help)
}

const MOST: i64 = u32::MAX as i64;
const SIZE: ParamKind = ParamKind::Int(1, MOST);
/// As `MAX_SIDE` of `epub render`.
const SIDE: ParamKind = ParamKind::Int(1, 16384);
const PERCENT: ParamKind = ParamKind::Float(0.0, 100.0);

const FORMATS: &[&str] = &[
    "png", "jpg", "jpeg", "jxl", "webp", "avif", "gif", "bmp", "tiff", "tif",
];

/// Every node type.
pub const NODES: &[NodeType] = &[
    NodeType {
        name: "load_folder",
        title: "Load folder",
        group: Group::Load,
        help: "The images of a folder or archive, in natural order",
        takes: Takes::Nothing,
        outputs: &[],
        gives: Gives::Kind(Kind::Files),
        params: &[param(
            "path",
            ParamKind::Path,
            DefaultValue::Book("the `folder` of the volume"),
            "The folder or archive to read",
        )],
    },
    NodeType {
        name: "load_archive",
        title: "Load archive",
        group: Group::Load,
        help: "The images of an archive or folder, in natural order",
        takes: Takes::Nothing,
        outputs: &[],
        gives: Gives::Kind(Kind::Files),
        params: &[param(
            "path",
            ParamKind::Path,
            DefaultValue::Book("the `folder` of the volume"),
            "The archive or folder to read",
        )],
    },
    NodeType {
        name: "load_pdf",
        title: "Load PDF",
        group: Group::Load,
        help: "The pages of a PDF, drawn as `pdf render` does",
        takes: Takes::Nothing,
        outputs: &[],
        gives: Gives::Kind(Kind::Files),
        params: &[
            param(
                "path",
                ParamKind::File,
                DefaultValue::Book("the `folder` of the volume"),
                "The PDF to read",
            ),
            param(
                "pages",
                ParamKind::Pages,
                DefaultValue::Unset,
                "The pages to draw, such as `1,3-5,odd`, or all of them",
            ),
            param(
                "max_dpi",
                ParamKind::IntOr(36, 2400, "native"),
                DefaultValue::Unset,
                "The most dots per inch of a page. Without it that is 600, and pages that are only one image keep their size",
            ),
            param(
                "color_dpi",
                ParamKind::Int(36, 2400),
                DefaultValue::Unset,
                "The same for pages in color",
            ),
            param(
                "min_coverage",
                PERCENT,
                DefaultValue::Float(15.0),
                "The percentage of a page that its sharpest images have to cover to give it their resolution",
            ),
            param(
                "color_model",
                ParamKind::File,
                DefaultValue::Unset,
                "The `.mclrpack` model that says which pages are only gray, to draw them as that",
            ),
            param(
                "box",
                ParamKind::Choice(&["media", "bleed", "trim", "art"]),
                DefaultValue::Unset,
                "The box to draw, instead of the one that viewers show",
            ),
            flag("reverse", false, "Take the last page as the first one"),
            flag(
                "no_fix_black",
                false,
                "Show black ink as the dark gray that it is on paper",
            ),
            flag(
                "no_overprint",
                false,
                "Let spot inks hide what is below them",
            ),
            flag("no_copy", false, "Draw a page that is only one JPEG too"),
        ],
    },
    NodeType {
        name: "load_epub",
        title: "Load EPUB",
        group: Group::Load,
        help: "The images of an EPUB as `epub extract` gives them, or its pages as `epub render` draws them",
        takes: Takes::Nothing,
        outputs: &[],
        gives: Gives::Kind(Kind::Files),
        params: &[
            param(
                "path",
                ParamKind::File,
                DefaultValue::Book("the `folder` of the volume"),
                "The EPUB to read",
            ),
            param(
                "mode",
                ParamKind::Choice(&["extract", "render"]),
                DefaultValue::Word("extract"),
                "`extract` takes the images as they are. `render` also draws pages with text, and the parameters below are only for it",
            ),
            param(
                "default_w",
                SIDE,
                DefaultValue::Unset,
                "The width of a page that does not give one, instead of that of most pages with only an image, or 1200. It needs `default_h`",
            ),
            param(
                "default_h",
                SIDE,
                DefaultValue::Unset,
                "The height of such a page, or 1800. It needs `default_w`",
            ),
            flag(
                "no_fix_black",
                false,
                "Leave text at the dark gray that black ink has on paper",
            ),
            param(
                "fonts",
                ParamKind::Fonts,
                DefaultValue::Unset,
                "Installed fonts or files for text without a font in the book. Each one is tried before the next one, for each character",
            ),
        ],
    },
    NodeType {
        name: "save_folder",
        title: "Save to folder",
        group: Group::Save,
        help: "Puts the pages into a folder when the whole run has worked",
        takes: Takes::One(Some(Kind::Files)),
        outputs: &[],
        gives: Gives::Nothing,
        params: &[param(
            "path",
            ParamKind::Folder,
            DefaultValue::Required,
            "The folder to save into",
        )],
    },
    NodeType {
        name: "save_archive",
        title: "Save archive",
        group: Group::Save,
        help: "Packs the pages into an archive when the whole run has worked",
        takes: Takes::One(Some(Kind::Files)),
        outputs: &[],
        gives: Gives::Nothing,
        params: &[
            param(
                "path",
                ParamKind::Folder,
                DefaultValue::Required,
                "The folder to save the archive into",
            ),
            param(
                "format",
                ParamKind::Choice(&["cbz", "cb7", "epub"]),
                DefaultValue::Word("cbz"),
                "The kind of archive",
            ),
            param(
                "compression_level",
                ParamKind::Int(0, 9),
                DefaultValue::Int(0),
                "How hard to compress. 0 stores images as they are",
            ),
            param(
                "name",
                ParamKind::Text,
                DefaultValue::Book("the archive title of the volume"),
                "The name of the archive, without the extension",
            ),
        ],
    },
    NodeType {
        name: "detect_color",
        title: "Detect color",
        group: Group::Pages,
        help: "Sends color pages one way and the others another",
        takes: Takes::One(None),
        outputs: &["color", "gray"],
        gives: Gives::Same,
        params: &[param(
            "color_model",
            ParamKind::File,
            DefaultValue::Required,
            "The `.mclrpack` model that says what is in color",
        )],
    },
    NodeType {
        name: "select",
        title: "Select pages",
        group: Group::Pages,
        help: "Splits off pages by number, format or size",
        takes: Takes::One(None),
        outputs: &["match", "rest"],
        gives: Gives::Same,
        params: &[
            param(
                "pages",
                ParamKind::Pages,
                DefaultValue::Unset,
                "Page numbers from 1, such as `1,3-5,odd`",
            ),
            param(
                "format",
                ParamKind::Choice(FORMATS),
                DefaultValue::Unset,
                "The format that the extension names",
            ),
            param("min_width", SIZE, DefaultValue::Unset, "The least width"),
            param("max_width", SIZE, DefaultValue::Unset, "The most width"),
            param("min_height", SIZE, DefaultValue::Unset, "The least height"),
            param("max_height", SIZE, DefaultValue::Unset, "The most height"),
        ],
    },
    NodeType {
        name: "join",
        title: "Merge pages",
        group: Group::Pages,
        help: "Puts branches back together",
        takes: Takes::Many,
        outputs: &[],
        gives: Gives::Same,
        params: &[],
    },
    NodeType {
        name: "infer",
        title: "Denoise / upscale",
        group: Group::Images,
        help: "Denoises or upscales with a `.ummodel` package, on a GPU",
        takes: Takes::One(Some(Kind::Images)),
        outputs: &[],
        gives: Gives::Kind(Kind::Images),
        params: &[
            param(
                "model",
                ParamKind::File,
                DefaultValue::Required,
                "The `.ummodel` package to run",
            ),
            param(
                "backend",
                ParamKind::Choice(&["auto", "cuda", "hip", "metal", "vulkan"]),
                DefaultValue::Word("auto"),
                "The GPU backend",
            ),
            param(
                "device",
                ParamKind::Int(0, i32::MAX as i64),
                DefaultValue::Int(0),
                "The GPU in that backend",
            ),
            param(
                "batch_size",
                SIZE,
                DefaultValue::Int(1),
                "Tiles in one call",
            ),
            param(
                "tile_size",
                SIZE,
                DefaultValue::Int(512),
                "The largest tile edge",
            ),
            param(
                "tile_overlap",
                ParamKind::Int(0, MOST),
                DefaultValue::Int(0),
                "Overlap of two tiles, less than half a tile",
            ),
            flag(
                "contrast_stretch",
                false,
                "Stretch the contrast of a page first",
            ),
            flag("tta", false, "Average the 8 flips and rotations of a page"),
            param(
                "background",
                ParamKind::Choice(&["black", "white"]),
                DefaultValue::Word("black"),
                "The color of padding",
            ),
            param(
                "precision",
                ParamKind::Choice(&["mixed", "fp16", "fp32"]),
                DefaultValue::Word("fp16"),
                "The precision to run at",
            ),
            param(
                "cache_dir",
                ParamKind::Folder,
                DefaultValue::Unset,
                "Where GPU plans and shaders are kept, if not with those of `pgrt infer`",
            ),
            flag("no_cache", false, "Build GPU plans and shaders every time"),
            flag("cuda_graph", true, "Capture the model in a CUDA graph"),
            param(
                "kernel_option",
                ParamKind::Options,
                DefaultValue::Unset,
                "Kernel switches, such as `{\"fp16_accumulation\": 0}`",
            ),
            param(
                "dll_dir",
                ParamKind::Folder,
                DefaultValue::Unset,
                "Another folder to look in for GPU libraries",
            ),
            param(
                "tiling",
                ParamKind::Choice(&["fixed", "variable", "even", "fewest-even"]),
                DefaultValue::Word("even"),
                "How a page is cut into tiles",
            ),
            param(
                "overlap_method",
                ParamKind::Choice(&["centered", "linear"]),
                DefaultValue::Word("centered"),
                "How neighboring tiles blend",
            ),
            flag(
                "fit_vram",
                false,
                "Raise `tile_size` to 1024 or 768 for pages that fit that in the free VRAM",
            ),
        ],
    },
    NodeType {
        name: "autolevel",
        title: "Auto level",
        group: Group::Images,
        help: "Stretches shades so that ink is black and paper is white, as `autolevel2` does",
        takes: Takes::One(Some(Kind::Images)),
        outputs: &[],
        gives: Gives::Kind(Kind::Images),
        params: &[
            param(
                "upper_limit",
                ParamKind::Int(1, 255),
                DefaultValue::Int(64),
                "How far from black and white to look for peaks",
            ),
            param(
                "peak_min_pct",
                ParamKind::Float(0.0, 100.0),
                DefaultValue::Float(0.25),
                "Percentage of pixels that a preferred peak has",
            ),
            param(
                "peak_prominence_pct",
                ParamKind::Float(0.0, 100.0),
                DefaultValue::Unset,
                "Percentage of pixels by which a peak stands out",
            ),
            param(
                "peak_offset",
                ParamKind::Int(-100, 100),
                DefaultValue::Int(0),
                "Added to the black that was found",
            ),
            flag("no_white", false, "Only look for black"),
            flag(
                "no_book_peak_fallback",
                false,
                "Level each page only by its own black",
            ),
            param(
                "book_peak_tolerance",
                ParamKind::Int(0, 127),
                DefaultValue::Int(6),
                "How far above the book's black a page's black may be",
            ),
            flag(
                "force_gray",
                false,
                "Turn pages that are not leveled gray too",
            ),
            flag("keep_colorspace", false, "Keep the colors of leveled pages"),
        ],
    },
    NodeType {
        name: "rescale",
        title: "Resize",
        group: Group::Images,
        help: "Changes the size of pages",
        takes: Takes::One(Some(Kind::Images)),
        outputs: &[],
        gives: Gives::Kind(Kind::Images),
        params: &[
            param(
                "kernel",
                ParamKind::Choice(&KERNELS),
                DefaultValue::Required,
                "The rescaling kernel, one of those of `rescale -h`",
            ),
            param(
                "mode",
                ParamKind::Choice(&["exact", "height", "width", "fit", "multiply"]),
                DefaultValue::Word("fit"),
                "How the new size is found",
            ),
            param("width", SIZE, DefaultValue::Unset, "The target width"),
            param("height", SIZE, DefaultValue::Unset, "The target height"),
            param(
                "factor",
                ParamKind::Positive,
                DefaultValue::Unset,
                "The factor for `multiply`",
            ),
        ],
    },
    NodeType {
        name: "posterize",
        title: "Posterize",
        group: Group::Images,
        help: "Turns pages gray with a few shades",
        takes: Takes::One(Some(Kind::Images)),
        outputs: &[],
        gives: Gives::Kind(Kind::Images),
        params: &[
            param(
                "bits",
                ParamKind::IntOr(1, 8, "auto"),
                DefaultValue::Int(4),
                "Bits that the shades fit in, or `auto` for as many as the shades of each page need",
            ),
            param(
                "threshold",
                ParamKind::Positive,
                DefaultValue::Float(0.01),
                "The percentage of the pixels that need to have a shade for `auto` to count it",
            ),
            param(
                "method",
                ParamKind::Choice(&["even", "lloyd"]),
                DefaultValue::Word("lloyd"),
                "Evenly spaced shades, or the closest to those of the page",
            ),
            flag(
                "use_ssimulacra2",
                false,
                "Leave pages alone that would look too different",
            ),
            param(
                "ssim_min",
                ParamKind::Float(0.0, 100.0),
                DefaultValue::Float(80.0),
                "The lowest SSIMULACRA2 score that is good enough",
            ),
            flag(
                "check_banding",
                false,
                "Leave pages alone where posterizing would cause banding in smooth areas",
            ),
            param(
                "max_fc",
                ParamKind::Float(0.0, 100.0),
                DefaultValue::Float(AUTO_MAX_BLOCK_FC_PCT),
                "The highest false-contour percentage allowed in any block",
            ),
            param(
                "max_smooth_mae",
                ParamKind::Float(0.0, 255.0),
                DefaultValue::Float(AUTO_MAX_BLOCK_SMOOTH_MAE),
                "The highest smooth-area mean absolute error (0..=255) allowed in any block",
            ),
        ],
    },
    NodeType {
        name: "optimize",
        title: "Optimize files",
        group: Group::Files,
        help: "Makes PNG and JPEG files smaller",
        takes: Takes::One(Some(Kind::Files)),
        outputs: &[],
        gives: Gives::Kind(Kind::Files),
        params: &[
            flag(
                "aggressive",
                false,
                "Spend more on PNG, and re-encode a JPEG at quality 97 if smaller",
            ),
            param(
                "level",
                ParamKind::Int(0, 6),
                DefaultValue::Int(1),
                "The oxipng preset for PNG",
            ),
        ],
    },
    NodeType {
        name: "level",
        title: "Levels",
        group: Group::Images,
        help: "Stretches the shades between the black and white that are given",
        takes: Takes::One(Some(Kind::Images)),
        outputs: &[],
        gives: Gives::Kind(Kind::Images),
        params: &[
            param(
                "black",
                ParamKind::Int(0, 255),
                DefaultValue::Required,
                "The shade that becomes black",
            ),
            param(
                "white",
                ParamKind::Int(0, 255),
                DefaultValue::Int(255),
                "The shade that becomes white",
            ),
            param(
                "gamma",
                ParamKind::PositiveOr("auto"),
                DefaultValue::Word("auto"),
                "The gamma of the shades in between, or `auto` for the one that `autolevel` takes for this `black`",
            ),
            flag("keep_colorspace", false, "Keep the colors of the pages"),
        ],
    },
    NodeType {
        name: "join_spreads",
        title: "Join spreads",
        group: Group::Pages,
        help: "Joins the two pages of each spread into one",
        takes: Takes::One(Some(Kind::Images)),
        outputs: &[],
        gives: Gives::Kind(Kind::Images),
        params: &[
            flag(
                "detect",
                false,
                "Find the spreads of a volume that lists none",
            ),
            flag(
                "reverse",
                false,
                "Put the page with the higher number on the left, as manga has it",
            ),
            param(
                "gap",
                ParamKind::Int(0, MOST),
                DefaultValue::Int(0),
                "Pixels of white on each side of a seam",
            ),
            param(
                "spreads",
                ParamKind::Text,
                DefaultValue::Unset,
                "Spreads to join for certain in a volume that lists none, such as `4-5,12-13`",
            ),
            flag(
                "both_orders",
                false,
                "Let `detect` compare pages in both orders, and join each spread in the one that fits. `reverse` is then only for those that are listed",
            ),
            param(
                "skip",
                ParamKind::Pages,
                DefaultValue::Unset,
                "Pages that `detect` leaves alone, such as `1,20-23`. The parameters below are for it too",
            ),
            param(
                "max_distinct",
                ParamKind::Positive,
                DefaultValue::Float(0.7),
                "How well two pages have to fit together compared to all others. Higher finds more, and 1 is no better than another page",
            ),
            param(
                "max_seam_ratio",
                ParamKind::Positive,
                DefaultValue::Float(2.5),
                "How much the drawing may change at the seam, where 1 is as little as within a page. Higher finds more",
            ),
            param(
                "min_correlation",
                ParamKind::Float(0.0, 1.0),
                DefaultValue::Float(0.25),
                "How alike the details on both sides of the seam have to be. Lower finds more",
            ),
            param(
                "min_coverage",
                PERCENT,
                DefaultValue::Float(5.0),
                "The percentage of the inner edges that has to be drawn on. Lower finds more",
            ),
            param(
                "min_segments",
                ParamKind::Int(0, 12),
                DefaultValue::Int(3),
                "How many of the 12 parts of the seam need details on both sides. Lower finds more",
            ),
            param(
                "min_variation",
                ParamKind::Float(0.0, 128.0),
                DefaultValue::Float(6.0),
                "How much the shades have to change along the seam, so that flat margins do not count. Lower finds more",
            ),
            param(
                "height_tolerance",
                PERCENT,
                DefaultValue::Float(2.0),
                "By which percentage the heights of the two pages may differ",
            ),
        ],
    },
    NodeType {
        name: "confirm",
        title: "Ask to go on",
        group: Group::Pages,
        help: "Waits for all pages before it, and asks whether to go on",
        takes: Takes::One(None),
        outputs: &[],
        gives: Gives::Same,
        params: &[param(
            "text",
            ParamKind::Text,
            DefaultValue::Word("Continue?"),
            "What to ask",
        )],
    },
    NodeType {
        name: "shiftname",
        title: "Renumber pages",
        group: Group::Pages,
        help: "Numbers pages again in their order, as `shiftname` does",
        takes: Takes::One(None),
        outputs: &[],
        gives: Gives::Same,
        params: &[
            param(
                "start",
                ParamKind::Int(0, MOST),
                DefaultValue::Int(0),
                "The number of the first page",
            ),
            param(
                "title",
                ParamKind::Text,
                DefaultValue::Unset,
                "What comes before the number, such as `Some Manga - v01`",
            ),
            flag(
                "spreads_aware",
                false,
                "Give a wide page the numbers of all pages it covers, such as `p004-005`",
            ),
        ],
    },
    NodeType {
        name: "rename",
        title: "Release names",
        group: Group::Pages,
        help: "Names pages as `releases` does, from the book and the page numbers they have",
        takes: Takes::One(None),
        outputs: &[],
        gives: Gives::Same,
        params: &[],
    },
    NodeType {
        name: "tag",
        title: "Tag pages",
        group: Group::Files,
        help: "Writes the archive title of the book and the email into pages",
        takes: Takes::One(Some(Kind::Files)),
        outputs: &[],
        gives: Gives::Kind(Kind::Files),
        params: &[],
    },
    NodeType {
        name: "encode_png",
        title: "Encode PNG",
        group: Group::Files,
        help: "Encodes pages as PNG",
        takes: Takes::One(Some(Kind::Images)),
        outputs: &[],
        gives: Gives::Kind(Kind::Files),
        params: &[flag(
            "pack_gray",
            false,
            "Pack gray pages with at most 16 shades into 1, 2 or 4 bits",
        )],
    },
    NodeType {
        name: "encode_jpeg",
        title: "Encode JPEG",
        group: Group::Files,
        help: "Encodes pages as JPEG",
        takes: Takes::One(Some(Kind::Images)),
        outputs: &[],
        gives: Gives::Kind(Kind::Files),
        params: &[
            param(
                "quality",
                ParamKind::Int(1, 100),
                DefaultValue::Int(98),
                "The quality",
            ),
            flag(
                "progressive_search",
                false,
                "Search for the smallest progressive scan script",
            ),
        ],
    },
    NodeType {
        name: "encode_jxl",
        title: "Encode JPEG XL",
        group: Group::Files,
        help: "Encodes pages as JPEG XL",
        takes: Takes::One(Some(Kind::Images)),
        outputs: &[],
        gives: Gives::Kind(Kind::Files),
        params: &[
            param(
                "quality",
                ParamKind::Int(1, 100),
                DefaultValue::Unset,
                "The quality, instead of a distance",
            ),
            param(
                "distance",
                ParamKind::Float(0.0, 25.0),
                DefaultValue::Float(1.0),
                "The visual distance, where 0 is lossless",
            ),
            param(
                "effort",
                ParamKind::Int(1, 10),
                DefaultValue::Int(9),
                "Higher is slower and smaller",
            ),
        ],
    },
];

/// The value of a parameter.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Arg {
    Bool(bool),
    Int(i64),
    Float(f64),
    Word(&'static str),
    Text(String),
    Path(PathBuf),
    Pages(PageSelection),
    Fonts(Vec<Font>),
    Options(BTreeMap<String, i64>),
}

impl Param {
    /// The value that `json` stands for, or what is wrong with it. A relative path counts from
    /// `base`.
    pub(crate) fn check(&self, json: &Value, base: &Path) -> Result<Arg, String> {
        let text = || json.as_str().filter(|text| !text.is_empty());
        let checked = match self.kind {
            ParamKind::Folder | ParamKind::File | ParamKind::Path => {
                text().map(|path| Arg::Path(base.join(path)))
            }
            ParamKind::Bool => json.as_bool().map(Arg::Bool),
            ParamKind::IntOr(.., word) | ParamKind::PositiveOr(word)
                if json
                    .as_str()
                    .is_some_and(|text| text.eq_ignore_ascii_case(word)) =>
            {
                Some(Arg::Word(word))
            }
            ParamKind::Int(low, high) | ParamKind::IntOr(low, high, _) => json
                .as_i64()
                .filter(|number| (low..=high).contains(number))
                .map(Arg::Int),
            ParamKind::Float(low, high) => json
                .as_f64()
                .filter(|number| (low..=high).contains(number))
                .map(Arg::Float),
            ParamKind::Positive | ParamKind::PositiveOr(_) => {
                json.as_f64().filter(|number| *number > 0.0).map(Arg::Float)
            }
            ParamKind::Choice(words) => text()
                .and_then(|text| words.iter().find(|word| word.eq_ignore_ascii_case(text)))
                .map(|word| Arg::Word(word)),
            ParamKind::Pages => text().and_then(|text| text.parse().ok()).map(Arg::Pages),
            ParamKind::Fonts => text().and_then(|text| {
                let fonts = text.split(';').map(|font| {
                    let mut font: Font = font.parse().ok()?;
                    if let FontSource::File(path) = &mut font.source {
                        *path = base.join(&*path);
                    }
                    Some(font)
                });
                fonts.collect::<Option<_>>().map(Arg::Fonts)
            }),
            ParamKind::Text => text().map(|text| Arg::Text(text.to_owned())),
            ParamKind::Options => json.as_object().and_then(|options| {
                let numbers = options
                    .iter()
                    .map(|(name, value)| Some((name.clone(), value.as_i64()?)));
                numbers.collect::<Option<_>>().map(Arg::Options)
            }),
        };
        checked.ok_or_else(|| format!("`{}` takes {}, not {json}", self.name, self.kind.takes()))
    }

    /// The value it has when it is not given.
    pub(crate) fn unset(&self) -> Option<Arg> {
        Some(match self.default {
            DefaultValue::Required | DefaultValue::Unset | DefaultValue::Book(_) => return None,
            DefaultValue::Bool(on) => Arg::Bool(on),
            DefaultValue::Int(number) => Arg::Int(number),
            DefaultValue::Float(number) => Arg::Float(number),
            DefaultValue::Word(word) => Arg::Word(word),
        })
    }
}

impl ParamKind {
    /// What it takes, in words.
    pub fn takes(self) -> String {
        match self {
            Self::Folder => "a folder".into(),
            Self::File => "a file".into(),
            Self::Path => "a folder or a file".into(),
            Self::Bool => "`true` or `false`".into(),
            Self::Int(low, MOST) => format!("a whole number from {low}"),
            Self::Int(low, high) => format!("a whole number from {low} to {high}"),
            Self::IntOr(low, high, word) => {
                format!("a whole number from {low} to {high} or `{word}`")
            }
            Self::Float(low, high) => format!("a number from {low} to {high}"),
            Self::Positive => "a number above 0".into(),
            Self::PositiveOr(word) => format!("a number above 0 or `{word}`"),
            Self::Choice(words) if words.len() > 10 => "a name".into(),
            Self::Choice(words) => format!("one of `{}`", words.join("`, `")),
            Self::Pages => "page numbers".into(),
            Self::Fonts => "fonts, such as `Literata; sans-serif=Inter.ttf`".into(),
            Self::Text => "a text".into(),
            Self::Options => "names with whole numbers".into(),
        }
    }
}

/// The parameters of a node in a file.
#[derive(Debug, Default)]
pub(crate) struct Args {
    pub values: BTreeMap<&'static str, Arg>,
    /// Those that the file has, and not only their default.
    pub given: BTreeSet<&'static str>,
}

impl Args {
    fn flag(&self, name: &str) -> bool {
        matches!(self.values.get(name), Some(Arg::Bool(true)))
    }

    fn int<T: TryFrom<i64>>(&self, name: &str) -> Option<T> {
        match self.values.get(name) {
            Some(Arg::Int(number)) => T::try_from(*number).ok(),
            _ => None,
        }
    }

    fn float(&self, name: &str) -> Option<f64> {
        match self.values.get(name) {
            Some(Arg::Float(number)) => Some(*number),
            _ => None,
        }
    }

    fn word(&self, name: &str) -> &'static str {
        match self.values.get(name) {
            Some(Arg::Word(word)) => word,
            _ => "",
        }
    }

    fn text(&self, name: &str) -> &str {
        match self.values.get(name) {
            Some(Arg::Text(text)) => text,
            _ => self.word(name),
        }
    }

    fn path(&self, name: &str) -> Option<PathBuf> {
        match self.values.get(name) {
            Some(Arg::Path(path)) => Some(path.clone()),
            _ => None,
        }
    }
}

/// The bits of `posterize`.
pub(crate) enum Bits {
    Fixed(u8),
    /// As many as the shades need that more than this percentage of the pixels have.
    Auto(f64),
}

/// A node that is ready to run.
pub(crate) enum Node {
    /// Without a path, the folder of the volume.
    LoadFolder(Option<PathBuf>),
    SaveFolder(PathBuf),
    /// Without a path, what the `folder` of the volume names.
    LoadArchive(Option<PathBuf>),
    LoadPdf(Box<LoadPdf>),
    LoadEpub(LoadEpub),
    SaveArchive {
        folder: PathBuf,
        format: ExportFormat,
        level: u8,
        /// Without one, the archive title of the volume.
        name: Option<String>,
    },
    DetectColor(Box<Model>),
    Select(Select),
    Join,
    Infer(Box<Infer>),
    Autolevel(Autolevel),
    Rescale {
        kernel: &'static str,
        target: ResizeTarget,
    },
    Posterize {
        bits: Bits,
        method: Method,
        min_score: Option<f64>,
        banding: Option<BandingLimits>,
    },
    Optimize {
        aggressive: bool,
        level: u8,
    },
    Level {
        levels: Levels,
        keep_colorspace: bool,
    },
    JoinSpreads(Box<JoinSpreads>),
    /// With what it asks.
    Confirm(String),
    Shiftname {
        start: u32,
        /// What comes before the number.
        head: String,
        spreads_aware: bool,
    },
    Rename,
    Tag,
    EncodePng {
        pack_gray: bool,
    },
    EncodeJpeg {
        quality: u8,
        search: bool,
    },
    EncodeJxl {
        target: JxlTarget,
        effort: u8,
    },
}

/// What a node that loads reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reads {
    Folder,
    Archive,
    /// A PDF or EPUB.
    Document,
}

impl Node {
    /// What a node that loads reads, and its path if it has one. `None` for the others.
    pub fn source(&self) -> Option<(Option<&PathBuf>, Reads)> {
        match self {
            Self::LoadFolder(path) => Some((path.as_ref(), Reads::Folder)),
            Self::LoadArchive(path) => Some((path.as_ref(), Reads::Archive)),
            Self::LoadPdf(pdf) => Some((pdf.path.as_ref(), Reads::Document)),
            Self::LoadEpub(epub) => Some((epub.path.as_ref(), Reads::Document)),
            _ => None,
        }
    }
}

pub(crate) struct LoadPdf {
    /// What the rest was made from, to tell whether another one is the same.
    pub args: BTreeMap<&'static str, Arg>,
    /// Without one, what the `folder` of the volume names. So for an EPUB.
    pub path: Option<PathBuf>,
    pub pages: Option<PageSelection>,
    pub kind: Option<CropTo>,
    pub reverse: bool,
    pub options: render::Options,
}

pub(crate) struct LoadEpub {
    pub path: Option<PathBuf>,
    /// How to draw its pages. Without it, its images are taken out.
    pub render: Option<RenderOptions>,
}

pub(crate) struct JoinSpreads {
    pub reverse: bool,
    pub gap: u32,
    /// For a volume that lists none.
    pub spreads: Vec<Vec<u32>>,
    /// Pages that are not looked at.
    pub skip: Option<PageSelection>,
    /// Whether a spread that is found can be in the other order than `reverse` says.
    pub both_orders: bool,
    /// How to find more of them, if it should.
    pub detect: Option<DetectOptions>,
}

pub(crate) enum Select {
    Pages(PageSelection),
    /// The extension, in the spelling of [`format_of`].
    Format(&'static str),
    Size {
        width: (u32, u32),
        height: (u32, u32),
    },
}

/// One spelling for each format.
pub(crate) fn format_of(extension: &str) -> &str {
    match extension {
        "jpeg" | "jpe" => "jpg",
        "tif" => "tiff",
        other => other,
    }
}

pub(crate) struct Infer {
    pub session: SessionSettings,
    pub pages: PageSettings,
}

/// What a session is opened with. Nodes with the same share one.
#[derive(Clone, PartialEq)]
pub(crate) struct SessionSettings {
    pub model: PathBuf,
    pub backend: &'static str,
    pub device: i32,
    pub precision: &'static str,
    pub cache_dir: Option<PathBuf>,
    pub no_cache: bool,
    pub cuda_graph: bool,
    pub kernel_options: BTreeMap<String, i64>,
    pub dll_dir: Option<PathBuf>,
}

/// How a node cuts up and prepares its pages.
#[derive(PartialEq)]
pub(crate) struct PageSettings {
    pub batch_size: u32,
    pub tile_size: u32,
    pub tile_overlap: u32,
    pub contrast_stretch: bool,
    pub tta: bool,
    pub background: &'static str,
    pub tiling: &'static str,
    pub overlap_method: &'static str,
    pub fit_vram: bool,
}

pub(crate) struct Autolevel {
    pub peaks: PeakOptions,
    pub offset: i64,
    /// `None` to level each page only by its own black.
    pub tolerance: Option<u8>,
    pub force_gray: bool,
    pub keep_colorspace: bool,
}

/// Puts the node of type `name` together from its checked parameters, or says what is wrong with
/// how they go together. Those that are required are there. `book` says whether there is one.
pub(crate) fn build(name: &str, args: &Args, book: bool) -> Result<Node, Vec<String>> {
    let path = |name| args.path(name).unwrap_or_default();
    let node = match name {
        "load_folder" => {
            let folder = args.path("path");
            if let Some(folder) = folder.as_ref().filter(|folder| !folder.exists()) {
                return Err(vec![format!("{} is not there", folder.display())]);
            }
            Node::LoadFolder(folder)
        }
        "save_folder" => {
            let folder = path("path");
            if folder.exists() && !folder.is_dir() {
                return Err(vec![format!("{} is not a folder", folder.display())]);
            }
            Node::SaveFolder(folder)
        }
        "load_archive" => {
            let file = args.path("path");
            if let Some(file) = file.as_ref().filter(|file| !file.exists()) {
                return Err(vec![format!("{} is not there", file.display())]);
            }
            Node::LoadArchive(file)
        }
        "load_pdf" => Node::LoadPdf(Box::new(load_pdf(args)?)),
        "load_epub" => Node::LoadEpub(load_epub(args)?),
        "save_archive" => {
            let folder = path("path");
            if folder.exists() && !folder.is_dir() {
                return Err(vec![format!("{} is not a folder", folder.display())]);
            }
            let name = args
                .given
                .contains("name")
                .then(|| args.text("name").to_owned());
            if name.as_deref() == Some("") {
                return Err(vec!["`name` cannot be empty".into()]);
            }
            let Ok(format) = args.word("format").parse() else {
                unreachable!("`format` has only choices that are formats")
            };
            Node::SaveArchive {
                folder,
                format,
                level: args.int("compression_level").unwrap_or_default(),
                name,
            }
        }
        "detect_color" => Node::DetectColor(Box::new(color_model(&path("color_model"))?)),
        "select" => Node::Select(select(args)?),
        "join" => Node::Join,
        "infer" => Node::Infer(Box::new(infer(args)?)),
        "autolevel" => Node::Autolevel(Autolevel {
            peaks: PeakOptions {
                upper_limit: args.int("upper_limit").unwrap_or_default(),
                peak_percentage: args.float("peak_min_pct"),
                peak_prominence: args.float("peak_prominence_pct"),
                skip_white: args.flag("no_white"),
            },
            offset: args.int("peak_offset").unwrap_or_default(),
            tolerance: args
                .int("book_peak_tolerance")
                .filter(|_| !args.flag("no_book_peak_fallback")),
            force_gray: args.flag("force_gray"),
            keep_colorspace: args.flag("keep_colorspace"),
        }),
        "rescale" => {
            let mode = args.word("mode");
            let (kind, needs) = match mode {
                "exact" => (Mode::Exact, "`width` and `height`"),
                "height" => (Mode::Height, "`height`"),
                "width" => (Mode::Width, "`width`"),
                "multiply" => (Mode::Multiply, "`factor`"),
                _ => (Mode::Fit, "`width` and `height`"),
            };
            let target = kind.target(args.int("width"), args.int("height"), args.float("factor"));
            Node::Rescale {
                kernel: args.word("kernel"),
                target: target.ok_or_else(|| vec![format!("`mode` `{mode}` needs {needs}")])?,
            }
        }
        "posterize" => Node::Posterize {
            bits: match args.int("bits") {
                Some(bits) => Bits::Fixed(bits),
                None => Bits::Auto(args.float("threshold").unwrap_or_default()),
            },
            method: match args.word("method") {
                "even" => Method::Even,
                _ => Method::Lloyd,
            },
            min_score: args
                .float("ssim_min")
                .filter(|_| args.flag("use_ssimulacra2")),
            banding: args.flag("check_banding").then(|| BandingLimits {
                max_fc_pct: args.float("max_fc").unwrap_or(AUTO_MAX_BLOCK_FC_PCT),
                max_smooth_mae: args
                    .float("max_smooth_mae")
                    .unwrap_or(AUTO_MAX_BLOCK_SMOOTH_MAE),
            }),
        },
        "optimize" => Node::Optimize {
            aggressive: args.flag("aggressive"),
            level: args.int("level").unwrap_or_default(),
        },
        "rename" | "tag" if !book => {
            return Err(vec!["it needs a book, give one with `--book`".into()]);
        }
        "level" => level(args)?,
        "join_spreads" => Node::JoinSpreads(Box::new(join_spreads(args, book)?)),
        "confirm" => Node::Confirm(args.text("text").to_owned()),
        "shiftname" => Node::Shiftname {
            start: args.int("start").unwrap_or_default(),
            head: match args.text("title") {
                "" => String::new(),
                title => format!("{title} - "),
            },
            spreads_aware: args.flag("spreads_aware"),
        },
        "rename" => Node::Rename,
        "tag" => Node::Tag,
        "encode_png" => Node::EncodePng {
            pack_gray: args.flag("pack_gray"),
        },
        "encode_jpeg" => Node::EncodeJpeg {
            quality: args.int("quality").unwrap_or_default(),
            search: args.flag("progressive_search"),
        },
        "encode_jxl" => {
            let target = match args.int("quality") {
                Some(_) if args.given.contains("distance") => {
                    return Err(vec!["give `quality` or `distance`, not both".into()]);
                }
                Some(quality) => JxlTarget::Quality(quality),
                None => JxlTarget::Distance(args.float("distance").unwrap_or_default() as f32),
            };
            Node::EncodeJxl {
                target,
                effort: args.int("effort").unwrap_or_default(),
            }
        }
        other => return Err(vec![format!("`{other}` cannot be built")]),
    };
    Ok(node)
}

fn color_model(path: &Path) -> Result<Model, Vec<String>> {
    Model::from_file(path).map_err(|error| {
        let path = path.display();
        vec![format!("{path} is not a `.mclrpack` color model: {error}")]
    })
}

/// The `path` of a node that reads a file of this kind.
fn document(args: &Args, extension: &str) -> Result<Option<PathBuf>, Vec<String>> {
    let Some(file) = args.path("path") else {
        return Ok(None);
    };
    let is_right = file
        .extension()
        .is_some_and(|found| found.eq_ignore_ascii_case(extension));
    if !file.is_file() {
        return Err(vec![format!("{} is not a file", file.display())]);
    }
    if !is_right {
        return Err(vec![format!(
            "{} is not a .{extension} file",
            file.display()
        )]);
    }
    Ok(Some(file))
}

fn join_spreads(args: &Args, book: bool) -> Result<JoinSpreads, Vec<String>> {
    let mut spreads: Vec<Vec<u32>> = Vec::new();
    let given = args.text("spreads");
    for text in given.split(',').filter(|_| !given.is_empty()) {
        let pages = parse_spread(text)
            .map_err(|error| vec![format!("`spreads` has {:?}: {error}", text.trim())])?;
        if let Some(page) = pages
            .iter()
            .find(|page| spreads.iter().flatten().any(|p| p == *page))
        {
            return Err(vec![format!("page {page} is in `spreads` twice")]);
        }
        spreads.push(pages);
    }
    if !book && spreads.is_empty() && !args.flag("detect") {
        return Err(vec![
            "it needs a book with the spreads, given with `--book`, or `detect` or `spreads`"
                .into(),
        ]);
    }
    let reverse = args.flag("reverse");
    let number = |name| args.float(name).unwrap_or_default();
    let detect = args.flag("detect").then(|| DetectOptions {
        rtl: reverse,
        // So that no page of them is taken for another one.
        pairs: spreads
            .iter()
            .flat_map(|pages| pages.windows(2))
            .map(|pair| (pair[0].into(), pair[1].into()))
            .collect(),
        params: DetectionParams {
            max_distinct: number("max_distinct"),
            max_seam_ratio: number("max_seam_ratio"),
            min_coverage: number("min_coverage") / 100.0,
            min_segments: args.int("min_segments").unwrap_or_default(),
            height_tol: number("height_tolerance") / 100.0,
            min_macro_std: number("min_variation"),
            min_corr: number("min_correlation"),
        },
        ..DetectOptions::default()
    });
    Ok(JoinSpreads {
        reverse,
        gap: args.int("gap").unwrap_or_default(),
        spreads,
        skip: match args.values.get("skip") {
            Some(Arg::Pages(pages)) => Some(pages.clone()),
            _ => None,
        },
        both_orders: args.flag("both_orders"),
        detect,
    })
}

fn load_pdf(args: &Args) -> Result<LoadPdf, Vec<String>> {
    /// Of a page without `max_dpi`, as for `pdf render`.
    const MAX_DPI: f64 = 600.0;
    let max_dpi = args.int::<u32>("max_dpi").map(f64::from);
    let is_native = args.word("max_dpi") == "native";
    let model = args.path("color_model").map(|path| color_model(&path));
    Ok(LoadPdf {
        args: args.values.clone(),
        path: document(args, "pdf")?,
        pages: match args.values.get("pages") {
            Some(Arg::Pages(pages)) => Some(pages.clone()),
            _ => None,
        },
        kind: match args.word("box") {
            "media" => Some(CropTo::Box(BoxKind::Media)),
            "bleed" => Some(CropTo::Box(BoxKind::Bleed)),
            "trim" => Some(CropTo::Box(BoxKind::Trim)),
            "art" => Some(CropTo::Box(BoxKind::Art)),
            _ => None,
        },
        reverse: args.flag("reverse"),
        options: render::Options {
            most: max_dpi.or((!is_native).then_some(MAX_DPI)),
            shrink_scans: max_dpi.is_some(),
            most_in_color: args.int::<u32>("color_dpi").map(f64::from),
            coverage: args.float("min_coverage").unwrap_or_default() / 100.0,
            black: !args.flag("no_fix_black"),
            overprint: !args.flag("no_overprint"),
            copy: !args.flag("no_copy"),
            model: model.transpose()?.map(Arc::new),
            // There are nodes for these.
            shades: render::Shades::All,
            optimize: false,
        },
    })
}

fn load_epub(args: &Args) -> Result<LoadEpub, Vec<String>> {
    let path = document(args, "epub")?;
    if args.word("mode") != "render" {
        let unused = args.given.iter();
        let unused: Vec<String> = unused
            .filter(|name| !matches!(**name, "path" | "mode"))
            .map(|name| format!("`{name}` is only for `mode` `render`"))
            .collect();
        if !unused.is_empty() {
            return Err(unused);
        }
        return Ok(LoadEpub { path, render: None });
    }
    let (width, height) = (args.int("default_w"), args.int("default_h"));
    if width.is_some() != height.is_some() {
        return Err(vec![
            "`default_w` and `default_h` have to be given together".into(),
        ]);
    }
    let fonts = match args.values.get("fonts") {
        Some(Arg::Fonts(fonts)) => fonts.clone(),
        _ => Vec::new(),
    };
    let missing = fonts.iter().filter_map(Font::missing);
    let missing: Vec<String> = missing
        .map(|path| format!("`fonts` has {}, which is not a file", path.display()))
        .collect();
    if !missing.is_empty() {
        return Err(missing);
    }
    Ok(LoadEpub {
        path,
        render: Some(RenderOptions {
            fonts,
            default_size: width.zip(height),
            dpi: None,
            scale: 1.0,
            margin: RenderOptions::MARGIN,
            pages: None,
            fix_black: !args.flag("no_fix_black"),
            force: false,
        }),
    })
}

fn level(args: &Args) -> Result<Node, Vec<String>> {
    let black: u8 = args.int("black").unwrap_or_default();
    let white: u8 = args.int("white").unwrap_or_default();
    if black >= white {
        return Err(vec!["`black` has to be below `white`".into()]);
    }
    let peaks = PeakResult {
        black: black.into(),
        white: white.into(),
        black_found: true,
        white_found: true,
    };
    let gamma = args.float("gamma").or_else(|| levels::gamma(peaks));
    let Some(gamma) = gamma else {
        return Err(vec![format!(
            "there is no `auto` gamma for a `black` of {black}, give `gamma` a number"
        )]);
    };
    Ok(Node::Level {
        levels: Levels {
            black,
            white,
            gamma,
        },
        keep_colorspace: args.flag("keep_colorspace"),
    })
}

fn select(args: &Args) -> Result<Select, Vec<String>> {
    let pages = match args.values.get("pages") {
        Some(Arg::Pages(pages)) => Some(pages.clone()),
        _ => None,
    };
    let format = args.values.get("format").map(|_| args.word("format"));
    let sizes =
        ["min_width", "max_width", "min_height", "max_height"].map(|name| args.int::<u32>(name));
    let by_size = sizes.iter().any(Option::is_some);
    if usize::from(pages.is_some()) + usize::from(format.is_some()) + usize::from(by_size) != 1 {
        return Err(vec![
            "give one of `pages`, `format`, or size limits such as `min_width`".into(),
        ]);
    }
    if let Some(pages) = pages {
        return Ok(Select::Pages(pages));
    }
    if let Some(format) = format {
        return Ok(Select::Format(format_of(format)));
    }
    let [min_width, max_width, min_height, max_height] = sizes;
    let width = (min_width.unwrap_or(0), max_width.unwrap_or(u32::MAX));
    let height = (min_height.unwrap_or(0), max_height.unwrap_or(u32::MAX));
    if width.0 > width.1 || height.0 > height.1 {
        return Err(vec!["a least size is above the most".into()]);
    }
    Ok(Select::Size { width, height })
}

fn infer(args: &Args) -> Result<Infer, Vec<String>> {
    let model = args.path("model").unwrap_or_default();
    let infer = Infer {
        session: SessionSettings {
            // The same file under another path is the same session.
            model: model.canonicalize().unwrap_or(model),
            backend: args.word("backend"),
            device: args.int("device").unwrap_or_default(),
            precision: args.word("precision"),
            cache_dir: args.path("cache_dir"),
            no_cache: args.flag("no_cache"),
            cuda_graph: args.flag("cuda_graph"),
            kernel_options: match args.values.get("kernel_option") {
                Some(Arg::Options(options)) => options.clone(),
                _ => BTreeMap::new(),
            },
            dll_dir: args.path("dll_dir"),
        },
        pages: PageSettings {
            batch_size: args.int("batch_size").unwrap_or_default(),
            tile_size: args.int("tile_size").unwrap_or_default(),
            tile_overlap: args.int("tile_overlap").unwrap_or_default(),
            contrast_stretch: args.flag("contrast_stretch"),
            tta: args.flag("tta"),
            background: args.word("background"),
            tiling: args.word("tiling"),
            overlap_method: args.word("overlap_method"),
            fit_vram: args.flag("fit_vram"),
        },
    };
    let (session, pages) = (&infer.session, &infer.pages);
    let mut mistakes = Vec::new();
    let model = session.model.display();
    let package = session
        .model
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("ummodel"));
    if !session.model.is_file() {
        mistakes.push(format!("{model} is not a file"));
    } else if !package {
        mistakes.push(format!(
            "{model} is not a `.ummodel` package, make one with `pemulih-gambar`"
        ));
    } else {
        #[cfg(feature = "pgrt")]
        mistakes.extend(crate::infer::check(session).err());
    }
    if u64::from(pages.tile_overlap) * 2 >= u64::from(pages.tile_size) {
        mistakes.push("`tile_overlap` must be less than half the `tile_size`".into());
    }
    if pages.fit_vram && pages.tta {
        mistakes.push("`fit_vram` cannot be used with `tta`".into());
    }
    if session
        .cache_dir
        .as_ref()
        .is_some_and(|path| path.is_file())
    {
        mistakes.push("`cache_dir` is a file, not a folder".into());
    }
    if let Some(folder) = session.dll_dir.as_ref().filter(|path| !path.is_dir()) {
        mistakes.push(format!("{} is not a folder", folder.display()));
    }
    if mistakes.is_empty() {
        Ok(infer)
    } else {
        Err(mistakes)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_limits_of_a_spread_are_those_of_the_detector() {
        let kind = NODES.iter().find(|kind| kind.name == "join_spreads");
        let params = |given: Value| {
            let mut args = Args::default();
            for param in kind.unwrap().params {
                let value = match given.get(param.name) {
                    Some(value) => Some(param.check(value, Path::new("")).unwrap()),
                    None => param.unset(),
                };
                args.values.extend(value.map(|value| (param.name, value)));
            }
            let join = join_spreads(&args, false).unwrap();
            join.detect.unwrap().params
        };
        assert_eq!(params(json!({"detect": true})), DetectionParams::default());
        let given = json!({
            "detect": true, "max_distinct": 1.5, "max_seam_ratio": 4, "min_correlation": 0.5,
            "min_coverage": 50, "min_segments": 7, "min_variation": 9, "height_tolerance": 25,
        });
        let expected = DetectionParams {
            max_distinct: 1.5,
            max_seam_ratio: 4.0,
            min_coverage: 0.5,
            min_segments: 7,
            height_tol: 0.25,
            min_macro_std: 9.0,
            min_corr: 0.5,
        };
        assert_eq!(params(given), expected);
    }
}
