//! Reading a workflow file and finding every mistake in it, before any page is read.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use nmanga_core::archive::{ArchiveError, Source, collect_all_comics};
use nmanga_core::config::Defaults;
use nmanga_core::export::ExportFormat;
use nmanga_core::number::Volume;
use nmanga_core::rename::fold;
use serde::de::{Deserialize, Deserializer, Error as _, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};

use crate::book::{self, Book, BookVolume, number_text};
use crate::nodes::{
    self, Args, DefaultValue, Gives, Kind, NODES, Node, NodeType, ParamKind, Reads, Takes,
};
use crate::save::{SaveTarget, save_target};

/// Why a workflow cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("cannot read {}: {error}", path.display())]
    Read {
        path: PathBuf,
        #[source]
        error: io::Error,
    },
    #[error("{} is not a workflow: {error}", path.display())]
    Json {
        path: PathBuf,
        #[source]
        error: serde_json::Error,
    },
    /// Everything that is wrong with it and its book, each with its place.
    #[error("{}", report(path, book.as_deref(), mistakes))]
    Mistakes {
        path: PathBuf,
        book: Option<PathBuf>,
        mistakes: Vec<String>,
    },
}

fn report(path: &Path, book: Option<&Path>, mistakes: &[String]) -> String {
    let count = mistakes.len();
    let s = if count == 1 { "" } else { "s" };
    let mut text = format!("{count} mistake{s} in {}", path.display());
    if let Some(book) = book {
        text.push_str(&format!(" with the book {}", book.display()));
    }
    for mistake in mistakes {
        text.push_str("\n- ");
        text.push_str(mistake);
    }
    text
}

/// What a workflow is checked against, besides its own file.
#[derive(Default)]
pub struct Setup<'a> {
    /// The book file, if the workflow runs for the volumes of one.
    pub book: Option<&'a Path>,
    /// The volumes of the book to run, or all of them if empty.
    pub volumes: &'a [Volume],
    /// Whether it runs for each folder and archive inside of the one that is loaded, instead of a book.
    pub recursive: bool,
    /// What the config of nmanga says, for what the book leaves out.
    pub defaults: Defaults,
    /// The year of a volume without one.
    pub year: u32,
}

/// A checked workflow.
pub struct Workflow {
    pub name: Option<String>,
    /// The nodes, in the order they run.
    pub steps: Vec<Step>,
    pub warnings: Vec<String>,
    /// The volumes that it runs for, none without a book.
    pub(crate) volumes: Vec<BookVolume>,
    /// The folders and archives that it runs for, none if it is not recursive.
    pub(crate) folders: Vec<PathBuf>,
    /// Goes into tags and archives.
    pub(crate) email: String,
}

pub struct Step {
    pub name: String,
    pub kind: &'static NodeType,
    pub(crate) node: Node,
    /// Where its pages come from.
    pub from: Vec<Link>,
    /// What leaves it.
    pub gives: Option<Kind>,
}

impl Step {
    /// Whether it starts only when all of its pages have arrived.
    pub fn waits(&self) -> bool {
        crate::run::needs_all(&self.node)
    }
}

/// An output of an earlier step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Link {
    pub step: usize,
    pub output: usize,
}

/// What one run of a workflow is about.
#[derive(Clone, Copy)]
pub(crate) enum Scope<'a> {
    /// What the workflow names.
    All,
    Volume(&'a BookVolume),
    /// A folder or an archive inside of the folder that is loaded.
    Folder(&'a Path),
}

impl<'a> Scope<'a> {
    pub(crate) fn volume(self) -> Option<&'a BookVolume> {
        match self {
            Self::Volume(volume) => Some(volume),
            _ => None,
        }
    }

    /// `None` if it is the only run.
    pub(crate) fn label(self) -> Option<String> {
        match self {
            Self::All => None,
            Self::Volume(volume) => Some(volume.label()),
            Self::Folder(folder) => Some(folder.file_name()?.display().to_string()),
        }
    }

    /// What a load node with this `path` reads. `None` if it needs a book.
    pub(crate) fn source<'b>(self, path: Option<&'b PathBuf>) -> Option<&'b Path>
    where
        'a: 'b,
    {
        match self {
            Self::Folder(folder) => Some(folder),
            Self::Volume(volume) => Some(path.unwrap_or(&volume.folder)),
            Self::All => path.map(PathBuf::as_path),
        }
    }
}

pub(crate) fn runs<'a>(volumes: &'a [BookVolume], folders: &'a [PathBuf]) -> Vec<Scope<'a>> {
    if volumes.is_empty() && folders.is_empty() {
        return vec![Scope::All];
    }
    let volumes = volumes.iter().map(Scope::Volume);
    let folders = folders.iter().map(|folder| Scope::Folder(folder));
    volumes.chain(folders).collect()
}

/// Whether a recursive workflow runs for it: an archive of a comic, or a folder that has images itself.
fn is_volume(path: &Path) -> Result<bool, ArchiveError> {
    if path.is_dir() {
        return Ok(!Source::open(path)?.images().is_empty());
    }
    let extension = path.extension().unwrap_or_default();
    Ok(["cbz", "cbr", "cb7"]
        .iter()
        .any(|known| extension.eq_ignore_ascii_case(known)))
}

/// The folders and archives inside of the folder that is loaded, without one that is saved to.
fn folders_inside(drafts: &[Draft], mistakes: &mut Vec<String>) -> Vec<PathBuf> {
    // One that could not be built has a mistake already.
    let Some(nodes) = drafts
        .iter()
        .map(|draft| draft.node.as_ref())
        .collect::<Option<Vec<_>>>()
    else {
        return Vec::new();
    };
    let mut loads = nodes.iter().filter(|node| node.source().is_some());
    let (Some(Node::LoadFolder(Some(path))), None) = (loads.next(), loads.next()) else {
        mistakes.push("`--recursive` needs one `load_folder`, and nothing else that loads".into());
        return Vec::new();
    };
    let mut folders = match collect_all_comics(path) {
        Ok(found) => found,
        Err(error) => {
            mistakes.push(error.to_string());
            return Vec::new();
        }
    };
    folders.retain(|folder| {
        let saved_to = |node: &&Node| match node {
            Node::SaveFolder(target) | Node::SaveArchive { folder: target, .. } => {
                same_folder(folder, target)
            }
            _ => false,
        };
        !nodes.iter().any(saved_to)
            && is_volume(folder).unwrap_or_else(|error| {
                mistakes.push(error.to_string());
                false
            })
    });
    if folders.is_empty() {
        mistakes.push(format!(
            "there are no folders with images, and no cbz, cbr or cb7, in {}",
            path.display()
        ));
    }
    folders
}

impl Workflow {
    /// The names of the volumes that it runs for: those of a book, or the folders and archives if it is
    /// recursive. None if it runs once.
    pub fn volumes(&self) -> Vec<String> {
        let runs = runs(&self.volumes, &self.folders);
        runs.into_iter().filter_map(Scope::label).collect()
    }

    /// Such as `detect.color`, or `load` for a node with one output.
    pub fn link_name(&self, link: Link) -> String {
        let step = &self.steps[link.step];
        output_name(&step.name, step.kind, link.output)
    }
}

fn output_name(node: &str, kind: &NodeType, output: usize) -> String {
    match kind.outputs.get(output) {
        Some(output) => format!("{node}.{output}"),
        None => node.to_owned(),
    }
}

/// A node while it is checked. Those with mistakes miss some of it.
struct Draft {
    name: String,
    kind: Option<&'static NodeType>,
    node: Option<Node>,
    from: Vec<String>,
    links: Vec<Link>,
}

/// The JSON of a file, in which no object has a key twice.
pub(crate) fn read_json(text: &[u8]) -> Result<Value, serde_json::Error> {
    serde_json::from_slice::<Unique>(text).and_then(|Unique| serde_json::from_slice(text))
}

/// Reads the JSON of a workflow file, which can still have any other mistake.
pub fn read(file: &Path) -> Result<Value, LoadError> {
    let path = file.to_path_buf();
    let text = match fs::read(file) {
        Ok(text) => text,
        Err(error) => return Err(LoadError::Read { path, error }),
    };
    read_json(&text).map_err(|error| LoadError::Json { path, error })
}

/// Reads and checks `file`, see [`check_file`].
pub fn load(
    file: &Path,
    sets: &[(String, String)],
    current: &Path,
    setup: &Setup,
) -> Result<Workflow, LoadError> {
    check_file(&read(file)?, file, sets, current, setup)
}

/// Checks a workflow, and fills its inputs with `sets`, which are names with values. Relative paths in it
/// count from the folder of `file`, which does not have to exist, and those in `sets` from `current`.
pub fn check_file(
    value: &Value,
    file: &Path,
    sets: &[(String, String)],
    current: &Path,
    setup: &Setup,
) -> Result<Workflow, LoadError> {
    let path = file.to_path_buf();
    let base = current.join(file);
    let base = base.parent().unwrap_or(current);
    let mut mistakes = Vec::new();
    let book = setup.book.map(|path| {
        let (defaults, year) = (&setup.defaults, setup.year);
        let mut book = book::read(path, current, defaults, year, &mut mistakes);
        select(&mut book, setup.volumes, &mut mistakes);
        book
    });
    let workflow = check(
        value,
        sets,
        (base, current),
        book,
        setup.recursive,
        &mut mistakes,
    );
    match workflow {
        Some(mut workflow) if mistakes.is_empty() => {
            if setup.book.is_none() {
                workflow.email.clone_from(&setup.defaults.ripper_email);
            }
            for step in &workflow.steps {
                if let Node::SaveArchive {
                    format: ExportFormat::Cb7,
                    ..
                } = step.node
                    && !workflow.email.is_empty()
                {
                    workflow.warnings.push(format!(
                        "`{}`: a cb7 cannot hold a comment, so the email is left out",
                        step.name
                    ));
                }
            }
            Ok(workflow)
        }
        _ => Err(LoadError::Mistakes {
            path,
            book: setup.book.map(Path::to_path_buf),
            mistakes,
        }),
    }
}

/// Keeps only the `wanted` volumes of the book, if there are any.
fn select(book: &mut Book, wanted: &[Volume], mistakes: &mut Vec<String>) {
    let known: Vec<String> = book
        .volumes
        .iter()
        .filter_map(|volume| volume.number.map(number_text))
        .collect();
    for &number in wanted {
        if !book
            .volumes
            .iter()
            .any(|volume| volume.number == Some(number))
        {
            mistakes.push(format!(
                "the book has no volume {}, it has `{}`",
                number_text(number),
                known.join("`, `")
            ));
        }
    }
    if !wanted.is_empty() {
        book.volumes
            .retain(|volume| volume.number.is_some_and(|number| wanted.contains(&number)));
    }
}

fn check(
    value: &Value,
    sets: &[(String, String)],
    (base, current): (&Path, &Path),
    book: Option<Book>,
    recursive: bool,
    mistakes: &mut Vec<String>,
) -> Option<Workflow> {
    let Some(file) = value.as_object() else {
        mistakes.push("the file is not an object".into());
        return None;
    };
    unknown_keys(
        file,
        &["version", "name", "inputs", "nodes", "layout"],
        "the file",
        mistakes,
    );
    if file.get("version").and_then(Value::as_u64) != Some(1) {
        mistakes.push("`version` has to be 1".into());
    }
    let name = match file.get("name") {
        None => None,
        Some(Value::String(name)) => Some(name.clone()),
        Some(_) => {
            mistakes.push("`name` has to be a text".into());
            None
        }
    };
    let inputs = inputs(file.get("inputs"), sets, mistakes);

    let Some(nodes) = file.get("nodes").and_then(Value::as_object) else {
        mistakes.push("`nodes` has to be an object with the nodes by their names".into());
        return None;
    };
    if nodes.is_empty() {
        mistakes.push("there are no nodes".into());
    }
    let mut drafts: Vec<Draft> = nodes
        .iter()
        .map(|(name, node)| draft(name, node, &inputs, base, current, book.is_some(), mistakes))
        .collect();
    link(&mut drafts, mistakes);
    let order = order(&drafts, mistakes)?;

    // In the order they run, with the links pointing at the new places.
    let mut place = vec![0; drafts.len()];
    for (new, &old) in order.iter().enumerate() {
        place[old] = new;
    }
    let mut slots: Vec<Option<Draft>> = drafts.into_iter().map(Some).collect();
    let mut drafts: Vec<Draft> = order.iter().filter_map(|&old| slots[old].take()).collect();
    for draft in &mut drafts {
        for link in &mut draft.links {
            link.step = place[link.step];
        }
    }

    let gives = kinds(&drafts, mistakes);
    joins(&drafts, mistakes);
    let mut warnings = unread(&drafts);
    if book.is_some()
        && !drafts
            .iter()
            .any(|draft| draft.node.as_ref().is_some_and(reads_book))
    {
        warnings.push(
            "no node reads anything from the book, and the workflow still runs once for each \
             volume"
                .into(),
        );
    }
    let (email, volumes) = book.map_or_else(Default::default, |book| (book.email, book.volumes));
    needs(&drafts, &volumes, mistakes);
    let folders = if recursive {
        folders_inside(&drafts, mistakes)
    } else {
        Vec::new()
    };
    places(&drafts, &runs(&volumes, &folders), mistakes);
    warnings.extend(tags_taken_out(&drafts));
    let steps = drafts.into_iter().zip(gives).map(|(draft, gives)| {
        Some(Step {
            name: draft.name,
            kind: draft.kind?,
            node: draft.node?,
            from: draft.links,
            gives,
        })
    });
    Some(Workflow {
        name,
        // A node that could not be built has a mistake, so this list is not used then.
        steps: steps.collect::<Option<_>>()?,
        warnings,
        volumes,
        folders,
        email,
    })
}

/// Whether a node takes anything from a book.
fn reads_book(node: &Node) -> bool {
    if let Some((path, _)) = node.source() {
        return path.is_none();
    }
    matches!(
        node,
        Node::SaveArchive { name: None, .. }
            | Node::DetectColor(_)
            | Node::JoinSpreads { .. }
            | Node::Rename
            | Node::Tag
    )
}

/// What a node needs that not every volume of a book has.
fn needs(drafts: &[Draft], volumes: &[BookVolume], mistakes: &mut Vec<String>) {
    for draft in drafts {
        if let Some(Node::Rename) = draft.node {
            for volume in volumes.iter().filter(|volume| volume.chapters.is_empty()) {
                let label = volume.label();
                mistakes.push(format!("{label}: `{}` needs `chapters`", draft.name));
            }
        }
    }
}

/// `optimize` removes some of what `tag` writes.
fn tags_taken_out(drafts: &[Draft]) -> Vec<String> {
    let mut warnings = Vec::new();
    // Whether the pages of a step may have been tagged. A step comes after those it reads.
    let mut tagged: Vec<bool> = Vec::with_capacity(drafts.len());
    for draft in drafts {
        let before = draft.links.iter().any(|link| tagged[link.step]);
        if before && matches!(draft.node, Some(Node::Optimize { .. })) {
            warnings.push(format!(
                "`{}` comes after `tag`, and takes some of the tags out again",
                draft.name
            ));
        }
        tagged.push(before || matches!(draft.node, Some(Node::Tag)));
    }
    warnings
}

pub(crate) fn unknown_keys(
    object: &Map<String, Value>,
    known: &[&str],
    what: &str,
    mistakes: &mut Vec<String>,
) {
    for key in object.keys().filter(|key| !known.contains(&key.as_str())) {
        mistakes.push(format!(
            "{what} has no `{key}`, it has `{}`",
            known.join("`, `")
        ));
    }
}

/// An input of a file, with what was given for it.
struct Input {
    kind: &'static str,
    value: Option<String>,
}

const INPUT_KINDS: [&str; 3] = ["folder", "file", "text"];

fn inputs<'a>(
    declared: Option<&'a Value>,
    sets: &[(String, String)],
    mistakes: &mut Vec<String>,
) -> BTreeMap<&'a str, Input> {
    let mut inputs = BTreeMap::new();
    let declared = match declared.map(Value::as_object) {
        None => None,
        Some(Some(declared)) => Some(declared),
        Some(None) => {
            mistakes.push("`inputs` has to be an object".into());
            None
        }
    };
    for (name, input) in declared.into_iter().flatten() {
        let what = format!("the input `{name}`");
        let kind = input.as_object().and_then(|input| {
            unknown_keys(input, &["type"], &what, mistakes);
            let kind = input.get("type")?.as_str()?;
            INPUT_KINDS.into_iter().find(|known| *known == kind)
        });
        if kind.is_none() {
            mistakes.push(format!(
                "{what} needs a `type`, one of `{}`",
                INPUT_KINDS.join("`, `")
            ));
        }
        let value = sets.iter().rev().find(|(set, _)| set == name);
        inputs.insert(
            name.as_str(),
            Input {
                kind: kind.unwrap_or("text"),
                value: value.map(|(_, value)| value.clone()),
            },
        );
    }
    let unknown: BTreeSet<&str> = sets
        .iter()
        .map(|(name, _)| name.as_str())
        .filter(|name| !inputs.contains_key(name))
        .collect();
    for name in unknown {
        let known: Vec<&str> = inputs.keys().copied().collect();
        mistakes.push(match known[..] {
            [] => format!("`--set {name}`: the file has no inputs"),
            _ => format!(
                "`--set {name}`: there is no such input, the file has `{}`",
                known.join("`, `")
            ),
        });
    }
    let missing: Vec<&str> = inputs
        .iter()
        .filter(|(_, input)| input.value.is_none())
        .map(|(name, _)| *name)
        .collect();
    if !missing.is_empty() {
        mistakes.push(format!(
            "no value for the inputs `{}`, give each with `--set NAME=VALUE`",
            missing.join("`, `")
        ));
    }
    inputs
}

/// A node on its own: its type and its parameters.
fn draft(
    name: &str,
    value: &Value,
    inputs: &BTreeMap<&str, Input>,
    base: &Path,
    current: &Path,
    book: bool,
    mistakes: &mut Vec<String>,
) -> Draft {
    let mut draft = Draft {
        name: name.to_owned(),
        kind: None,
        node: None,
        from: Vec::new(),
        links: Vec::new(),
    };
    let mut wrong = |text: String| mistakes.push(format!("`{name}`: {text}"));
    if name.is_empty() || name.contains('.') {
        wrong("a node name cannot be empty or have a `.`".into());
    }
    let Some(node) = value.as_object() else {
        wrong("a node has to be an object".into());
        return draft;
    };
    for key in node.keys() {
        if !["type", "from", "params"].contains(&key.as_str()) {
            wrong(format!(
                "a node has no `{key}`, it has `type`, `from`, `params`"
            ));
        }
    }
    let typed = node.get("type").and_then(Value::as_str);
    let Some(kind) = NODES.iter().find(|kind| Some(kind.name) == typed) else {
        let known: Vec<&str> = NODES.iter().map(|kind| kind.name).collect();
        let known = known.join("`, `");
        wrong(match typed {
            Some(typed) => format!("there is no type `{typed}`, there are `{known}`"),
            None => format!("it needs a `type`, one of `{known}`"),
        });
        return draft;
    };
    draft.kind = Some(kind);

    let from = node.get("from");
    match (kind.takes, from) {
        (Takes::Nothing, None) => {}
        (Takes::Nothing, Some(_)) => wrong(format!("`{}` takes no `from`", kind.name)),
        (_, None) => wrong("it needs a `from`".into()),
        (_, Some(Value::String(from))) => draft.from = vec![from.clone()],
        (Takes::Many, Some(Value::Array(from))) if !from.is_empty() => {
            match from
                .iter()
                .map(|from| from.as_str().map(str::to_owned))
                .collect()
            {
                Some(from) => draft.from = from,
                None => wrong("`from` has to be a list of links".into()),
            }
        }
        (Takes::Many, Some(_)) => wrong("`from` has to be a list of links".into()),
        (_, Some(_)) => wrong("`from` has to be one link, only `join` takes several".into()),
    }

    let params = match node.get("params") {
        None => &Map::new(),
        Some(Value::Object(params)) => params,
        Some(_) => {
            wrong("`params` has to be an object".into());
            return draft;
        }
    };
    let mut args = Args::default();
    let mut complete = true;
    for (key, value) in params {
        let Some(param) = kind.params.iter().find(|param| param.name == key) else {
            let known: Vec<&str> = kind.params.iter().map(|param| param.name).collect();
            wrong(match known[..] {
                [] => format!("`{}` takes no parameters, not `{key}`", kind.name),
                _ => format!(
                    "`{}` has no parameter `{key}`, it has `{}`",
                    kind.name,
                    known.join("`, `")
                ),
            });
            complete = false;
            continue;
        };
        args.given.insert(param.name);
        let checked = match value.as_str().and_then(|text| text.strip_prefix('$')) {
            None => param.check(value, base),
            Some(input) => match inputs.get(input) {
                None => Err(format!("there is no input `{input}`")),
                // Already a mistake of the whole file.
                Some(Input { value: None, .. }) => {
                    complete = false;
                    continue;
                }
                Some(Input {
                    kind: input_kind,
                    value: Some(set),
                }) => {
                    let fits = match *input_kind {
                        "folder" => matches!(param.kind, ParamKind::Folder),
                        "file" => matches!(param.kind, ParamKind::File),
                        _ => true,
                    };
                    if fits {
                        param.check(&typed_value(set, param.kind), current)
                    } else {
                        Err(format!(
                            "`{key}` takes {}, and the input `{input}` is a {input_kind}",
                            param.kind.takes()
                        ))
                    }
                }
            },
        };
        match checked {
            Ok(value) => {
                args.values.insert(param.name, value);
            }
            Err(text) => {
                wrong(text);
                complete = false;
            }
        }
    }
    for param in kind.params {
        if args.given.contains(param.name) {
            continue;
        }
        match param.unset() {
            Some(value) => {
                args.values.insert(param.name, value);
            }
            None if matches!(param.default, DefaultValue::Required) => {
                wrong(format!("it needs the parameter `{}`", param.name));
                complete = false;
            }
            None if matches!(param.default, DefaultValue::Book(_)) && !book => {
                wrong(format!(
                    "it needs the parameter `{}`, or a book given with `--book`",
                    param.name
                ));
                complete = false;
            }
            None => {}
        }
    }
    if complete {
        match nodes::build(kind.name, &args, book) {
            Ok(node) => draft.node = Some(node),
            Err(texts) => texts.into_iter().for_each(wrong),
        }
    }
    draft
}

/// The value of `--set`, as the file would have it.
fn typed_value(text: &str, kind: ParamKind) -> Value {
    let value = match kind {
        ParamKind::Int(..) | ParamKind::IntOr(..) => text.parse::<i64>().ok().map(Value::from),
        ParamKind::Float(..) | ParamKind::Positive | ParamKind::PositiveOr(_) => text
            .parse()
            .ok()
            .and_then(Number::from_f64)
            .map(Value::Number),
        ParamKind::Bool => text.parse::<bool>().ok().map(Value::from),
        _ => None,
    };
    value.unwrap_or_else(|| Value::from(text))
}

/// Turns the names in `from` into links.
fn link(drafts: &mut [Draft], mistakes: &mut Vec<String>) {
    let names: BTreeMap<String, usize> = drafts
        .iter()
        .enumerate()
        .map(|(at, draft)| (draft.name.clone(), at))
        .collect();
    for at in 0..drafts.len() {
        let mut links = Vec::new();
        for from in &drafts[at].from {
            let (node, output) = match from.split_once('.') {
                Some((node, output)) => (node, Some(output)),
                None => (from.as_str(), None),
            };
            let mut wrong = |text: String| mistakes.push(format!("`{}`: {text}", drafts[at].name));
            let Some(&step) = names.get(node) else {
                wrong(format!("`from` names `{node}`, which is no node"));
                continue;
            };
            let Some(kind) = drafts[step].kind else {
                continue;
            };
            let found = match output {
                _ if kind.gives == Gives::Nothing => {
                    wrong(format!("`{node}` saves its pages and gives none on"));
                    continue;
                }
                None if kind.outputs.is_empty() => Some(0),
                Some(output) => kind.outputs.iter().position(|known| *known == output),
                None => None,
            };
            match found {
                Some(output) => links.push(Link { step, output }),
                None if kind.outputs.is_empty() => wrong(format!(
                    "`{node}` has one output, write `{node}` instead of `{from}`"
                )),
                None => {
                    let outputs: Vec<String> = (0..kind.outputs.len())
                        .map(|output| output_name(node, kind, output))
                        .collect();
                    wrong(format!(
                        "`{node}` has several outputs, name one of `{}` instead of `{from}`",
                        outputs.join("`, `")
                    ));
                }
            }
        }
        drafts[at].links = links;
    }
}

/// The order the nodes run in, which keeps that of the file where it can. A loop is a mistake.
fn order(drafts: &[Draft], mistakes: &mut Vec<String>) -> Option<Vec<usize>> {
    let mut placed = vec![false; drafts.len()];
    let mut order = Vec::with_capacity(drafts.len());
    let ready = |at: usize, placed: &[bool]| {
        !placed[at] && drafts[at].links.iter().all(|link| placed[link.step])
    };
    while let Some(at) = (0..drafts.len()).find(|&at| ready(at, &placed)) {
        placed[at] = true;
        order.push(at);
    }
    let Some(mut at) = placed.iter().position(|placed| !placed) else {
        return Some(order);
    };
    // Every node that is left has a link from one that is left, so going back finds a loop.
    let mut walked = Vec::new();
    while !walked.contains(&at) {
        walked.push(at);
        let back = drafts[at].links.iter().find(|link| !placed[link.step])?;
        at = back.step;
    }
    let start = walked.iter().position(|&seen| seen == at)?;
    let names: Vec<&str> = walked[start..]
        .iter()
        .rev()
        .map(|&at| drafts[at].name.as_str())
        .collect();
    mistakes.push(format!(
        "`{}`: the links go in a circle, {} > {}",
        names[0],
        names.join(" > "),
        names[0]
    ));
    None
}

/// What leaves each node, and whether its links fit.
fn kinds(drafts: &[Draft], mistakes: &mut Vec<String>) -> Vec<Option<Kind>> {
    let mut gives: Vec<Option<Kind>> = Vec::with_capacity(drafts.len());
    for draft in drafts {
        let Some(kind) = draft.kind else {
            gives.push(None);
            continue;
        };
        let inputs: Vec<(usize, Kind)> = draft
            .links
            .iter()
            .filter_map(|link| Some((link.step, gives[link.step]?)))
            .collect();
        let first = inputs.first().copied();
        if let (Takes::One(Some(Kind::Files)), Some((step, Kind::Images))) = (kind.takes, first) {
            mistakes.push(format!(
                "`{}`: it takes files and `{}` gives images, put an encode node in between",
                draft.name, drafts[step].name
            ));
        }
        if let Some((step, one)) = first
            && kind.takes == Takes::Many
            && let Some((other, another)) = inputs.iter().find(|(_, kind)| *kind != one)
        {
            mistakes.push(format!(
                "`{}`: `{}` gives {} and `{}` gives {}, both have to be the same",
                draft.name,
                drafts[step].name,
                one.name(),
                drafts[*other].name,
                another.name()
            ));
        }
        gives.push(match kind.gives {
            Gives::Nothing => None,
            Gives::Kind(kind) => Some(kind),
            Gives::Same => first.map(|(_, kind)| kind),
        });
    }
    gives
}

/// One way that pages can get to a node.
#[derive(Clone)]
struct Way {
    /// The node the pages come from.
    source: usize,
    /// Which output they have to take at the nodes that split them.
    taken: BTreeMap<usize, usize>,
    path: String,
}

impl Way {
    /// Whether every page that goes the one way also goes the other.
    fn covers(&self, other: &Way) -> bool {
        self.source == other.source
            && self
                .taken
                .iter()
                .all(|(node, output)| other.taken.get(node) == Some(output))
    }
}

/// Finds the joins that some page surely reaches twice. Whether two `select` nodes overlap only
/// shows while running.
fn joins(drafts: &[Draft], mistakes: &mut Vec<String>) {
    let mut ways: Vec<Vec<Way>> = Vec::with_capacity(drafts.len());
    for (at, draft) in drafts.iter().enumerate() {
        let inputs: Vec<Vec<Way>> = draft
            .links
            .iter()
            .map(|link| {
                let from = &drafts[link.step];
                let split = from.kind.filter(|kind| !kind.outputs.is_empty());
                ways[link.step]
                    .iter()
                    .map(|way| {
                        let mut way = way.clone();
                        if split.is_some() {
                            way.taken.insert(link.step, link.output);
                        }
                        if let Some(kind) = from.kind {
                            let output = output_name(&from.name, kind, link.output);
                            // The path so far ends with the bare name of the node.
                            let before = way.path.strip_suffix(&from.name).unwrap_or(&way.path);
                            way.path = format!("{before}{output} > {}", draft.name);
                        }
                        way
                    })
                    .collect()
            })
            .collect();
        let twice = inputs.iter().enumerate().find_map(|(first, ways)| {
            let later = inputs[first + 1..].iter().flatten();
            ways.iter().find_map(|way| {
                let other = later
                    .clone()
                    .find(|other| way.covers(other) || other.covers(way))?;
                Some((way, other))
            })
        });
        let mut all: Vec<Way> = Vec::new();
        if let Some((first, second)) = twice {
            mistakes.push(format!(
                "`{}`: pages reach it twice, by `{}` and by `{}`",
                draft.name, first.path, second.path
            ));
            // One of them is enough for what comes after.
            all.push(first.clone());
        } else if draft.links.is_empty() {
            all.push(Way {
                source: at,
                taken: BTreeMap::new(),
                path: draft.name.clone(),
            });
        } else {
            all = inputs.into_iter().flatten().collect();
            merge(&mut all, drafts);
        }
        ways.push(all);
    }
}

/// Puts together ways that differ only in the output of one node and cover both, so that splitting
/// and joining again and again does not double them each time.
fn merge(ways: &mut Vec<Way>, drafts: &[Draft]) {
    let both = |a: &Way, b: &Way| {
        if a.source != b.source || a.taken.len() != b.taken.len() {
            return None;
        }
        let mut differ = a
            .taken
            .iter()
            .filter(|(node, output)| b.taken.get(node) != Some(output));
        let (&node, _) = differ.next()?;
        let outputs = drafts[node].kind?.outputs.len();
        (differ.next().is_none() && b.taken.contains_key(&node) && outputs == 2).then_some(node)
    };
    loop {
        let found = (0..ways.len()).find_map(|a| {
            (a + 1..ways.len()).find_map(|b| Some((a, b, both(&ways[a], &ways[b])?)))
        });
        let Some((a, b, node)) = found else {
            return;
        };
        ways.remove(b);
        ways[a].taken.remove(&node);
    }
}

/// Looks at what each volume reads and where it saves: the folders of the book have to be there,
/// no save may go into a folder that is read, and no two volumes may save to the same place.
fn places(drafts: &[Draft], runs: &[Scope], mistakes: &mut Vec<String>) {
    let mut found = Vec::new();
    let mut sources = Vec::new();
    for run in runs {
        for load in drafts {
            let Some((path, reads)) = load.node.as_ref().and_then(Node::source) else {
                continue;
            };
            let Some(folder) = run.source(path) else {
                continue;
            };
            // One that the workflow names was checked with its node.
            if let (None, Some(volume)) = (path, run.volume()) {
                let (there, what) = match reads {
                    Reads::Folder => (folder.is_dir(), "a folder"),
                    Reads::Archive => (folder.exists(), "there"),
                    Reads::Document => (folder.is_file(), "a file"),
                };
                if !there {
                    let label = volume.label();
                    found.push(format!("{label}: {} is not {what}", folder.display()));
                }
            }
            sources.push((&load.name, folder.to_path_buf()));
        }
    }
    // Who saves to each target first: the run and the node.
    let mut taken: HashMap<String, (usize, &String)> = HashMap::new();
    for (at, run) in runs.iter().enumerate() {
        for save in drafts {
            let target = save.node.as_ref().and_then(|node| save_target(node, *run));
            let Some(SaveTarget {
                path: target,
                archive,
            }) = target
            else {
                continue;
            };
            for (load, source) in &sources {
                if same_folder(source, &target) {
                    let how = match archive {
                        Some(_) => "over the archive",
                        None => "into the folder",
                    };
                    found.push(format!(
                        "`{}`: it would save {how} that `{load}` reads",
                        save.name
                    ));
                }
            }
            let key = fold(&target.to_string_lossy());
            let (first, node) = *taken.entry(key).or_insert((at, &save.name));
            let is_shared = match (runs[first], *run) {
                (Scope::Volume(first), Scope::Volume(volume)) => {
                    first.folder != volume.folder
                        // The same number was told of already.
                        && (first.number.is_none() || first.number != volume.number)
                }
                // Such as `v01` and `v01.cbz`.
                (Scope::Folder(_), Scope::Folder(_)) => first != at,
                _ => false,
            };
            if is_shared {
                let label = |run: Scope| run.label().unwrap_or_default();
                found.push(format!(
                    "`{}`: {} and {} would both save to {}",
                    save.name,
                    label(runs[first]),
                    label(*run),
                    target.display()
                ));
            } else if first == at && node != &save.name && archive.is_some() {
                // Folders take the pages of more than one node, an archive does not.
                found.push(format!(
                    "`{node}` and `{}` would both write {}",
                    save.name,
                    target.display()
                ));
            }
        }
    }
    let mut seen = BTreeSet::new();
    found.retain(|mistake| seen.insert(mistake.clone()));
    mistakes.append(&mut found);
}

/// Also when the two are spelled with another case on a disk that does not mind, or one is a link.
#[cfg(unix)]
fn same_folder(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    matches!(
        (fs::metadata(a), fs::metadata(b)),
        (Ok(a), Ok(b)) if (a.dev(), a.ino()) == (b.dev(), b.ino())
    )
}

/// Windows gives the name as it is on the disk.
#[cfg(not(unix))]
fn same_folder(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

fn unread(drafts: &[Draft]) -> Vec<String> {
    let read: BTreeSet<(usize, usize)> = drafts
        .iter()
        .flat_map(|draft| &draft.links)
        .map(|link| (link.step, link.output))
        .collect();
    let mut warnings = Vec::new();
    for (at, draft) in drafts.iter().enumerate() {
        let Some(kind) = draft.kind.filter(|kind| kind.gives != Gives::Nothing) else {
            continue;
        };
        for output in 0..kind.outputs.len().max(1) {
            if !read.contains(&(at, output)) {
                let name = output_name(&draft.name, kind, output);
                warnings.push(format!(
                    "nothing reads `{name}`, so its pages are not saved"
                ));
            }
        }
    }
    warnings
}

/// Only looks for an object with a key twice, as `serde_json` would drop a node without a word.
/// The value is read on its own, as numbers do not survive a visitor with `arbitrary_precision`.
struct Unique;

impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Keys;

        impl<'de> Visitor<'de> for Keys {
            type Value = Unique;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON value")
            }

            fn visit_unit<E>(self) -> Result<Unique, E> {
                Ok(Unique)
            }

            fn visit_bool<E>(self, _: bool) -> Result<Unique, E> {
                Ok(Unique)
            }

            fn visit_i64<E>(self, _: i64) -> Result<Unique, E> {
                Ok(Unique)
            }

            fn visit_u64<E>(self, _: u64) -> Result<Unique, E> {
                Ok(Unique)
            }

            fn visit_f64<E>(self, _: f64) -> Result<Unique, E> {
                Ok(Unique)
            }

            fn visit_str<E>(self, _: &str) -> Result<Unique, E> {
                Ok(Unique)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Unique, A::Error> {
                while seq.next_element::<Unique>()?.is_some() {}
                Ok(Unique)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Unique, A::Error> {
                let mut keys = BTreeSet::new();
                while let Some(key) = map.next_key::<String>()? {
                    map.next_value::<Unique>()?;
                    if let Some(key) = keys.replace(key) {
                        return Err(A::Error::custom(format!("`{key}` is there twice")));
                    }
                }
                Ok(Unique)
            }
        }

        deserializer.deserialize_any(Keys)
    }
}
