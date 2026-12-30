//! A document as a tree.

use quick_xml::escape::{resolve_html5_entity, unescape_with};
use quick_xml::events::{BytesStart, Event};
use quick_xml::reader::Reader;

use crate::PaintError;

/// How many elements can be inside of each other. Laying out calls itself for each, and Chromium also
/// stops at some depth.
const MAX_DEPTH: usize = 200;

pub struct Document {
    /// The root element is the first one, and each comes before what is in it.
    pub nodes: Vec<Node>,
}

pub struct Node {
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub kind: Kind,
}

pub enum Kind {
    Element(Element),
    Text(String),
}

pub struct Element {
    /// Without a prefix.
    pub name: String,
    /// With their prefixes.
    pub attributes: Vec<(String, String)>,
}

impl Element {
    pub fn get(&self, name: &str) -> Option<&str> {
        let found = self.attributes.iter().find(|(key, _)| key == name);
        found.map(|(_, value)| value.as_str())
    }

    /// The address of an `image` in an `svg`, which can have the old prefix.
    pub fn link(&self) -> Option<&str> {
        self.get("href").or_else(|| self.get("xlink:href"))
    }
}

impl Document {
    pub fn read(text: &str) -> Result<Self, PaintError> {
        let broken = |reason: String| PaintError::NotWellFormed(reason);
        let mut reader = Reader::from_str(text);
        let mut nodes: Vec<Node> = Vec::new();
        let mut open: Vec<usize> = Vec::new();
        loop {
            let event = reader
                .read_event()
                .map_err(|error| broken(error.to_string()))?;
            let empty = matches!(event, Event::Empty(_));
            match event {
                Event::Start(tag) | Event::Empty(tag) => {
                    if open.is_empty() && !nodes.is_empty() {
                        return Err(broken("it has more than one root".into()));
                    }
                    if open.len() >= MAX_DEPTH {
                        return Err(broken(format!(
                            "it has more than {MAX_DEPTH} elements inside of each other"
                        )));
                    }
                    let element = element(&tag).map_err(broken)?;
                    let at = add(&mut nodes, open.last(), Kind::Element(element));
                    if !empty {
                        open.push(at);
                    }
                }
                Event::End(_) => {
                    open.pop();
                }
                Event::Text(found) => add_text(&mut nodes, open.last(), &found),
                Event::CData(found) => add_text(&mut nodes, open.last(), &found),
                Event::GeneralRef(name) => {
                    let name = format!("&{};", &*name);
                    let text = unescape_with(&name, resolve_html5_entity);
                    let text = text.map_err(|error| broken(error.to_string()))?;
                    add_text(&mut nodes, open.last(), &text);
                }
                Event::Eof => break,
                _ => {}
            }
        }
        if let Some(&at) = open.last() {
            let name = match &nodes[at].kind {
                Kind::Element(element) => element.name.as_str(),
                Kind::Text(_) => "",
            };
            return Err(broken(format!("<{name}> is not closed")));
        }
        if nodes.is_empty() {
            return Err(broken("it is empty".into()));
        }
        Ok(Self { nodes })
    }

    pub fn element(&self, at: usize) -> Option<&Element> {
        match &self.nodes[at].kind {
            Kind::Element(element) => Some(element),
            Kind::Text(_) => None,
        }
    }

    /// All of the text in an element.
    pub fn text(&self, at: usize) -> String {
        let children = self.nodes[at].children.iter();
        children
            .map(|&child| match &self.nodes[child].kind {
                Kind::Text(text) => text.clone(),
                Kind::Element(_) => self.text(child),
            })
            .collect()
    }

    /// The start tag of an element, to name it in a message.
    pub fn tag(&self, at: usize) -> String {
        let Some(element) = self.element(at) else {
            return self.nodes[at]
                .parent
                .map_or_else(String::new, |parent| self.tag(parent));
        };
        let class = element
            .get("class")
            .map(|class| format!(" class=\"{class}\""));
        format!("<{}{}>", element.name, class.unwrap_or_default())
    }
}

fn add(nodes: &mut Vec<Node>, parent: Option<&usize>, kind: Kind) -> usize {
    let at = nodes.len();
    let parent = parent.copied();
    if let Some(parent) = parent {
        nodes[parent].children.push(at);
    }
    nodes.push(Node {
        parent,
        children: Vec::new(),
        kind,
    });
    at
}

/// A text with an entity in it comes in pieces, and is one text here.
fn add_text(nodes: &mut Vec<Node>, parent: Option<&usize>, text: &str) {
    let Some(&at) = parent else {
        return;
    };
    let last = nodes[at].children.last().copied();
    if let Some(Kind::Text(before)) = last.map(|last| &mut nodes[last].kind) {
        before.push_str(text);
    } else {
        add(nodes, parent, Kind::Text(text.to_owned()));
    }
}

fn element(tag: &BytesStart) -> Result<Element, String> {
    let name = tag.name();
    let name: &str = name.as_ref();
    let mut parts = name.split(':');
    let (first, second) = (parts.next().unwrap_or_default(), parts.next());
    if first.is_empty() || second == Some("") || parts.next().is_some() {
        return Err(format!("`{name}` is not a name"));
    }
    let mut attributes = Vec::new();
    for attribute in tag.attributes() {
        let attribute = attribute.map_err(|error| error.to_string())?;
        let value = unescape_with(&attribute.value, resolve_html5_entity);
        let value = value.map_err(|error| error.to_string())?;
        let key: &str = attribute.key.as_ref();
        attributes.push((key.to_owned(), value.into_owned()));
    }
    Ok(Element {
        name: second.unwrap_or(first).to_owned(),
        attributes,
    })
}
