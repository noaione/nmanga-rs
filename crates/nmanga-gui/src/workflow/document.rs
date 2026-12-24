//! A workflow while it is edited, and its file.

use std::collections::BTreeSet;
use std::io;
use std::mem;

use eframe::egui::{Id, Pos2, pos2, vec2};
use egui_snarl::{InPinId, NodeId, OutPinId, Snarl};
use nmanga_orchestra::{Gives, NODES, NodeType, Takes};
use serde::Serialize;
use serde_json::ser::{Formatter, Serializer};
use serde_json::{Map, Value, json};

pub type Graph = Snarl<Node>;

#[derive(Clone)]
pub struct Node {
    /// No other node has it, as the file knows them by their names.
    pub name: String,
    pub kind: &'static NodeType,
    /// Only those that are given, as the file has them. They can be wrong.
    pub params: Map<String, Value>,
}

pub const INPUT_KINDS: [&str; 3] = ["folder", "file", "text"];

#[derive(Clone)]
pub struct Input {
    pub name: String,
    /// One of [`INPUT_KINDS`].
    pub kind: &'static str,
}

#[derive(Clone, Default)]
pub struct Document {
    /// Empty without one.
    pub name: String,
    pub inputs: Vec<Input>,
    pub graph: Graph,
}

/// Between nodes that get their place from here.
const COLUMN: f32 = 195.0;
const ROW: f32 = 150.0;

/// `name`, or with the first number behind it that is not taken.
pub fn free_name(name: &str, is_taken: impl Fn(&str) -> bool) -> String {
    let numbered = (2..).map(|number| format!("{name}_{number}"));
    let mut names = [name.to_owned()].into_iter().chain(numbered);
    names.find(|name| !is_taken(name)).unwrap_or_default()
}

pub fn add(graph: &mut Graph, kind: &'static NodeType, at: Pos2) -> NodeId {
    let name = free_name(kind.name, |name| {
        graph.nodes().any(|node| node.name == name)
    });
    let params = Map::new();
    graph.insert_node(at, Node { name, kind, params })
}

/// Connects two nodes. An input that takes one link loses the one that it has.
pub fn connect(graph: &mut Graph, from: OutPinId, to: InPinId) {
    if graph[to.node].kind.takes != Takes::Many {
        graph.drop_inputs(to);
    }
    graph.connect(from, to);
}

/// The links in the `from` of a node.
fn links(node: &Value) -> Option<Vec<&str>> {
    match node.get("from") {
        None => Some(Vec::new()),
        Some(Value::Array(links)) => links.iter().map(Value::as_str).collect(),
        Some(link) => Some(vec![link.as_str()?]),
    }
}

/// Without what can be written in two ways, and without the places of the nodes.
fn normal(file: &Value) -> Value {
    let is_empty = |value: &Value| match value {
        Value::Object(object) => object.is_empty(),
        Value::Array(list) => list.is_empty(),
        Value::String(text) => text.is_empty(),
        _ => false,
    };
    let mut file = file.clone();
    let Some(object) = file.as_object_mut() else {
        return file;
    };
    object.remove("layout");
    for key in ["name", "inputs"] {
        if object.get(key).is_some_and(is_empty) {
            object.remove(key);
        }
    }
    let nodes = object.get_mut("nodes").and_then(Value::as_object_mut);
    for node in nodes.into_iter().flat_map(Map::values_mut) {
        let Some(node) = node.as_object_mut() else {
            continue;
        };
        for key in ["from", "params"] {
            if node.get(key).is_some_and(is_empty) {
                node.remove(key);
            }
        }
        if let Some(Value::Array(links)) = node.get_mut("from") {
            links.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
            if let [link] = &links[..] {
                node["from"] = link.clone();
            }
        }
    }
    file
}

impl Document {
    /// `None` if something of the file would be lost when it is saved again.
    pub fn from_json(file: &Value) -> Option<Self> {
        let mut document = Self {
            name: file.get("name").map_or(Some(""), Value::as_str)?.to_owned(),
            ..Self::default()
        };
        for (name, input) in file
            .get("inputs")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            let kind = input.get("type")?.as_str()?;
            document.inputs.push(Input {
                name: name.clone(),
                kind: INPUT_KINDS.into_iter().find(|known| *known == kind)?,
            });
        }

        let graph = &mut document.graph;
        let nodes = file.get("nodes")?.as_object()?;
        let mut ids = Vec::new();
        let mut homeless = Vec::new();
        for (name, node) in nodes {
            let kind = node.get("type")?.as_str()?;
            let node = Node {
                name: name.clone(),
                kind: NODES.iter().find(|known| known.name == kind)?,
                params: node
                    .get("params")
                    .map_or_else(|| Some(Map::new()), |params| params.as_object().cloned())?,
            };
            let place = file.get("layout").and_then(|layout| {
                let place = layout.get(name)?.as_array()?;
                let [x, y] = [place.first()?.as_f64()?, place.get(1)?.as_f64()?];
                // Further away nothing can be drawn.
                (x.abs() < 1e6 && y.abs() < 1e6).then(|| pos2(x as f32, y as f32))
            });
            let id = graph.insert_node(place.unwrap_or_default(), node);
            ids.push(id);
            if place.is_none() {
                homeless.push(id);
            }
        }
        for (&id, node) in ids.iter().zip(nodes.values()) {
            for link in links(node)? {
                let (from, output) = match link.split_once('.') {
                    Some((from, output)) => (from, Some(output)),
                    None => (link, None),
                };
                let from = ids[nodes.keys().position(|name| name == from)?];
                let kind = graph[from].kind;
                let output = match output {
                    Some(output) => kind.outputs.iter().position(|known| *known == output)?,
                    None => 0,
                };
                if kind.gives == Gives::Nothing || graph[id].kind.takes == Takes::Nothing {
                    return None;
                }
                graph.connect(
                    OutPinId { node: from, output },
                    InPinId { node: id, input: 0 },
                );
            }
        }
        arrange(graph, &homeless);
        (normal(&document.to_json()) == normal(file)).then_some(document)
    }

    pub fn to_json(&self) -> Value {
        let mut file = Map::new();
        file.insert("version".into(), 1.into());
        if !self.name.is_empty() {
            file.insert("name".into(), self.name.as_str().into());
        }
        if !self.inputs.is_empty() {
            let inputs = self.inputs.iter();
            let inputs = inputs.map(|input| (input.name.clone(), json!({"type": input.kind})));
            file.insert("inputs".into(), Value::Object(inputs.collect()));
        }
        let (mut nodes, mut layout) = (Map::new(), Map::new());
        for (id, place, node) in self.graph.nodes_pos_ids() {
            let mut entry = Map::new();
            entry.insert("type".into(), node.kind.name.into());
            // The graph has them in no order.
            let from = self.graph.in_pin(InPinId { node: id, input: 0 }).remotes;
            let from: BTreeSet<OutPinId> = from.into_iter().collect();
            let mut from: Vec<Value> = from
                .into_iter()
                .map(|from| {
                    let before = &self.graph[from.node];
                    match before.kind.outputs.get(from.output) {
                        Some(output) => format!("{}.{output}", before.name).into(),
                        None => before.name.as_str().into(),
                    }
                })
                .collect();
            match from.len() {
                0 => None,
                1 => entry.insert("from".into(), from.remove(0)),
                _ => entry.insert("from".into(), from.into()),
            };
            if !node.params.is_empty() {
                entry.insert("params".into(), node.params.clone().into());
            }
            nodes.insert(node.name.clone(), entry.into());
            let place = [place.x.round() as i64, place.y.round() as i64];
            layout.insert(node.name.clone(), json!(place));
        }
        file.insert("nodes".into(), nodes.into());
        file.insert("layout".into(), layout.into());
        file.into()
    }

    pub fn has_input(&self, name: &str) -> bool {
        self.inputs.iter().any(|input| input.name == name)
    }

    /// Also changes the parameters that take their value from it.
    pub fn rename_input(&mut self, at: usize, name: &str) {
        let old = mem::replace(&mut self.inputs[at].name, name.to_owned());
        let old = Value::from(format!("${old}"));
        let params = self
            .graph
            .nodes_mut()
            .flat_map(|node| node.params.values_mut());
        for value in params.filter(|value| **value == old) {
            *value = format!("${name}").into();
        }
    }
}

/// Puts these nodes into columns, each behind those that it reads, and below the others.
fn arrange(graph: &mut Graph, homeless: &[NodeId]) {
    let wires: Vec<_> = graph.wires().map(|(from, to)| (from, to.node)).collect();
    let ids: Vec<NodeId> = graph.nodes_pos_ids().map(|(id, ..)| id).collect();
    let mut columns = vec![0; ids.len()];
    let at = |node: NodeId| ids.iter().position(|id| *id == node).unwrap_or_default();
    // As often as the longest way has steps. A loop has no end, so this may not look for one.
    for _ in 0..ids.len() {
        for &(from, to) in &wires {
            columns[at(to)] = columns[at(to)]
                .max(columns[at(from.node)] + 1)
                .min(ids.len());
        }
    }
    let others = graph
        .nodes_pos_ids()
        .filter(|(id, ..)| !homeless.contains(id));
    let top = others
        .map(|(_, place, _)| place.y + ROW)
        .fold(0.0, f32::max);
    for column in 0..=ids.len() {
        // Close to what they read, with the first output above the second.
        let mut rows: Vec<(f32, NodeId)> = homeless
            .iter()
            .filter(|id| columns[at(**id)] == column)
            .map(|&id| {
                let from = wires.iter().filter(|(_, to)| *to == id);
                let from: Vec<f32> = from
                    .map(|(from, _)| {
                        let y = graph
                            .get_node_info(from.node)
                            .map_or(0.0, |node| node.pos.y);
                        let middle = graph[from.node].kind.outputs.len().max(1) - 1;
                        y + (from.output as f32 - middle as f32 / 2.0) * ROW
                    })
                    .collect();
                (from.iter().sum::<f32>() / from.len().max(1) as f32, id)
            })
            .collect();
        rows.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut next = top;
        for (y, id) in rows {
            let y = y.max(next);
            next = y + ROW;
            if let Some(node) = graph.get_node_info_mut(id) {
                node.pos = (vec2(column as f32 * COLUMN, y)).to_pos2();
            }
        }
    }
}

/// `{ "a": 1, "b": [1, 2] }` on one line, as a person would write it.
struct Spaced;

impl Formatter for Spaced {
    fn begin_array_value<W: ?Sized + io::Write>(
        &mut self,
        out: &mut W,
        first: bool,
    ) -> io::Result<()> {
        out.write_all(if first { b"" } else { b", " })
    }

    fn begin_object_key<W: ?Sized + io::Write>(
        &mut self,
        out: &mut W,
        first: bool,
    ) -> io::Result<()> {
        out.write_all(if first { b" " } else { b", " })
    }

    fn begin_object_value<W: ?Sized + io::Write>(&mut self, out: &mut W) -> io::Result<()> {
        out.write_all(b": ")
    }

    fn end_object<W: ?Sized + io::Write>(&mut self, out: &mut W) -> io::Result<()> {
        out.write_all(b" }")
    }
}

pub fn on_one_line(value: &Value) -> String {
    if value.as_object().is_some_and(Map::is_empty) {
        return "{}".to_owned();
    }
    let mut text = Vec::new();
    let mut serializer = Serializer::with_formatter(&mut text, Spaced);
    match value.serialize(&mut serializer) {
        Ok(()) => String::from_utf8_lossy(&text).into_owned(),
        Err(_) => value.to_string(),
    }
}

/// The text of a file, with a line for each input and node.
pub fn to_text(file: &Value) -> String {
    let parts = file.as_object().into_iter().flatten().map(|(key, value)| {
        let value = match value.as_object().filter(|object| !object.is_empty()) {
            Some(object) => {
                let lines = object.iter();
                let lines = lines.map(|(name, value)| {
                    format!("    {}: {}", Value::from(name.as_str()), on_one_line(value))
                });
                format!("{{\n{}\n  }}", lines.collect::<Vec<_>>().join(",\n"))
            }
            None => on_one_line(value),
        };
        format!("  {}: {value}", Value::from(key.as_str()))
    });
    format!("{{\n{}\n}}\n", parts.collect::<Vec<_>>().join(",\n"))
}

/// The versions of a document, to go back to.
#[derive(Default)]
pub struct History {
    undo: Vec<Document>,
    redo: Vec<Document>,
    now: Document,
    /// The file of `now`.
    pub file: Value,
    /// The field that made the last change. What is typed into one is a single step.
    field: Option<Id>,
}

/// More steps back than this are forgotten.
const STEPS: usize = 200;

impl History {
    pub fn new(document: &Document) -> Self {
        Self {
            now: document.clone(),
            file: document.to_json(),
            ..Self::default()
        }
    }

    /// Takes over what has changed. `field` has the focus.
    pub fn follow(&mut self, document: &Document, field: Option<Id>) {
        let file = document.to_json();
        if file == self.file {
            return;
        }
        self.file = file;
        let before = mem::replace(&mut self.now, document.clone());
        self.redo.clear();
        if field.is_none() || field != self.field {
            self.undo.push(before);
            if self.undo.len() > STEPS {
                self.undo.remove(0);
            }
        }
        self.field = field;
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) -> Option<Document> {
        let document = self.undo.pop()?;
        self.redo.push(mem::replace(&mut self.now, document));
        Some(self.moved())
    }

    pub fn redo(&mut self) -> Option<Document> {
        let document = self.redo.pop()?;
        self.undo.push(mem::replace(&mut self.now, document));
        Some(self.moved())
    }

    fn moved(&mut self) -> Document {
        self.file = self.now.to_json();
        self.field = None;
        self.now.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn a_file_stays_what_it_is() {
        let guide = include_str!("../../../../docs/orchestra.md");
        let blocks = guide.split("```json\n").skip(1);
        let blocks = blocks.filter_map(|block| block.split("```").next());
        let files: Vec<Value> = blocks
            .filter_map(|block| serde_json::from_str(block).ok())
            .filter(|file: &Value| file.get("nodes").is_some())
            .chain([read(super::super::EXAMPLE)])
            .collect();
        assert!(files.len() > 5);
        for file in files {
            let document = Document::from_json(&file).unwrap();
            let text = to_text(&document.to_json());
            let again = read(&text);
            assert_eq!(normal(&again), normal(&file), "{text}");
            // Now with the places of the nodes.
            assert_eq!(Document::from_json(&again).unwrap().to_json(), again);
            for (from, to) in document.graph.wires() {
                let x = |node| document.graph.get_node_info(node).unwrap().pos.x;
                assert!(x(from.node) < x(to.node), "{text}");
            }
            let mut places: Vec<String> = again["layout"]
                .as_object()
                .unwrap()
                .values()
                .map(Value::to_string)
                .collect();
            places.sort();
            places.dedup();
            assert_eq!(places.len(), document.graph.nodes().count());
        }
        let text = to_text(&read(
            r#"{"version":1,"nodes":{"a":{"type":"b","params":{"c":[1,2.50]}}},"x":{}}"#,
        ));
        assert_eq!(
            text,
            "{\n  \"version\": 1,\n  \"nodes\": {\n    \"a\": { \"type\": \"b\", \"params\": { \"c\": [1, 2.50] } }\n  },\n  \"x\": {}\n}\n"
        );
    }

    #[test]
    fn what_would_be_lost_is_refused() {
        let load = r#""load": {"type": "load_folder"}"#;
        for nodes in [
            r#""a": {"type": "unknown"}"#.to_owned(),
            r#""a": {"type": "load_folder", "color": 1}"#.to_owned(),
            r#""a": {"type": "load_folder", "from": "a"}"#.to_owned(),
            format!(r#"{load}, "a": {{"type": "join", "from": ["load", "gone"]}}"#),
            format!(r#"{load}, "a": {{"type": "join", "from": ["load", "load"]}}"#),
            format!(r#"{load}, "a": {{"type": "autolevel", "from": "load.gray"}}"#),
            r#""a.b": {"type": "load_folder"}, "a": {"type": "autolevel", "from": "a.b"}"#
                .to_owned(),
        ] {
            let file = format!(r#"{{"version": 1, "nodes": {{{nodes}}}}}"#);
            assert!(Document::from_json(&read(&file)).is_none(), "{file}");
        }
        for file in [
            "[]",
            r#"{"version": 2, "nodes": {}}"#,
            r#"{"version": 1}"#,
            r#"{"version": 1, "nodes": {}, "name": 3}"#,
            r#"{"version": 1, "nodes": {}, "inputs": {"a": {"type": "folder", "help": "b"}}}"#,
        ] {
            assert!(Document::from_json(&read(file)).is_none(), "{file}");
        }
        // Wrong parameters and loops can be fixed here.
        let file = r#"{"version": 1, "nodes": {
            "a": {"type": "autolevel", "from": "b", "params": {"what": [1]}},
            "b": {"type": "autolevel", "from": "a"}
        }}"#;
        assert!(Document::from_json(&read(file)).is_some());
    }

    #[test]
    fn a_new_node_does_not_move_the_others() {
        let file = r#"{"version": 1, "nodes": {
            "a": {"type": "load_folder"},
            "b": {"type": "autolevel", "from": "a"}
        }, "layout": {"a": [500, 70]}}"#;
        let file = Document::from_json(&read(file)).unwrap().to_json();
        assert_eq!(file["layout"]["a"], json!([500, 70]));
        assert!(file["layout"]["b"][1].as_i64().unwrap() > 70);
    }
}
