//! A document as a tree.

use quick_xml::escape::{resolve_html5_entity, unescape_with};
use quick_xml::events::{BytesStart, Event};
use quick_xml::reader::Reader;

use crate::PaintError;

/// How many elements can be inside of each other. Laying out calls itself for each, and Chromium also
/// stops at some depth.
const MAX_DEPTH: usize = 120;

#[derive(Clone)]
pub struct Document {
    /// The root element is the first one, and each comes before what is in it.
    pub nodes: Vec<Node>,
}

#[derive(Clone)]
pub struct Node {
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub kind: Kind,
    /// The element that a `::first-letter` is for, which is not always the one that it is in.
    pub owner: Option<usize>,
    /// Of a part of a list, see `style::say`.
    pub number: i64,
}

/// The first letter of `owner`, which is the start of one of its texts.
pub struct Letter {
    pub text: usize,
    pub owner: usize,
    pub end: usize,
}

#[derive(Clone)]
pub enum Kind {
    Element(Element),
    Text(String),
}

#[derive(Clone)]
pub struct Element {
    /// Without a prefix.
    pub name: String,
    /// With their prefixes.
    pub attributes: Vec<(String, String)>,
}

impl Element {
    /// Whether it is one that only a style sheet has, such as `::before`.
    pub fn is_generated(&self) -> bool {
        self.name.starts_with("::")
    }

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

    /// Adds a `::marker`, `::before` and `::after` with a text to each element that `wants` one.
    pub fn generate(self, wants: impl Fn(&Self, usize, &str) -> bool) -> Self {
        let mut all: Vec<[bool; 3]> = Vec::with_capacity(self.nodes.len());
        for at in 0..self.nodes.len() {
            let is_element = self.element(at).is_some();
            all.push(
                ["::marker", "::before", "::after"]
                    .map(|name| is_element && wants(&self, at, name)),
            );
        }
        if !all.iter().flatten().any(|&one| one) {
            return self;
        }
        let mut nodes = Vec::with_capacity(self.nodes.len());
        // Where each node is now. The ones that are open are kept with where they were, as the numbers go
        // up in the order of the document.
        let mut places = vec![0; self.nodes.len()];
        let mut open: Vec<usize> = Vec::new();
        let add_one = |nodes: &mut Vec<Node>, parent: usize, name: &str| {
            let element = Element {
                name: name.to_owned(),
                attributes: Vec::new(),
            };
            let at = add(nodes, Some(&parent), Kind::Element(element));
            add(nodes, Some(&at), Kind::Text(String::new()));
        };
        for (at, node) in self.nodes.into_iter().enumerate() {
            while let Some(last) = open.pop_if(|last| Some(*last) != node.parent) {
                if all[last][2] {
                    add_one(&mut nodes, places[last], "::after");
                }
            }
            let parent = node.parent.map(|parent| places[parent]);
            places[at] = add(&mut nodes, parent.as_ref(), node.kind);
            open.push(at);
            if all[at][0] {
                add_one(&mut nodes, places[at], "::marker");
            }
            if all[at][1] {
                add_one(&mut nodes, places[at], "::before");
            }
        }
        while let Some(last) = open.pop() {
            if all[last][2] {
                add_one(&mut nodes, places[last], "::after");
            }
        }
        Self { nodes }
    }

    /// Puts letters into a `::first-letter`. They are in the order of the document.
    pub fn split(self, letters: Vec<Letter>) -> Self {
        let mut nodes = Vec::with_capacity(self.nodes.len() + 3 * letters.len());
        let mut letters = letters.into_iter().peekable();
        let mut places = Vec::with_capacity(self.nodes.len());
        for (at, node) in self.nodes.into_iter().enumerate() {
            let parent = node.parent.map(|parent| places[parent]);
            places.push(nodes.len());
            let (text, letter) = match (node.kind, letters.next_if(|one| one.text == at)) {
                (Kind::Text(text), Some(letter)) => (text, letter),
                (kind, _) => {
                    let at = add(&mut nodes, parent.as_ref(), kind);
                    nodes[at].number = node.number;
                    continue;
                }
            };
            let element = Element {
                name: "::first-letter".to_owned(),
                attributes: Vec::new(),
            };
            let inside = add(&mut nodes, parent.as_ref(), Kind::Element(element));
            nodes[inside].owner = Some(places[letter.owner]);
            let (letter, rest) = text.split_at(letter.end);
            add(&mut nodes, Some(&inside), Kind::Text(letter.to_owned()));
            if !rest.is_empty() {
                add(&mut nodes, parent.as_ref(), Kind::Text(rest.to_owned()));
            }
        }
        Self { nodes }
    }

    /// Puts what is in some elements next to them, which are those that `is_gone` is for. Only a text still has
    /// such an element around it, as that says how it looks.
    pub fn lift(&mut self, is_gone: impl Fn(usize) -> bool) {
        // Those further in are first, so that what is in them goes all the way up.
        for at in (1..self.nodes.len()).rev().filter(|&at| is_gone(at)) {
            let Some(parent) = self.nodes[at].parent else {
                continue;
            };
            let children = std::mem::take(&mut self.nodes[at].children);
            let language = self.language(at).map(str::to_owned);
            for &child in &children {
                let Kind::Element(element) = &mut self.nodes[child].kind else {
                    continue;
                };
                let is_said = element.get("lang").or(element.get("xml:lang")).is_some();
                if let Some(language) = language.clone().filter(|_| !is_said) {
                    element.attributes.push(("lang".to_owned(), language));
                }
                self.nodes[child].parent = Some(parent);
            }
            let around = &mut self.nodes[parent].children;
            if let Some(place) = around.iter().position(|&one| one == at) {
                around.splice(place..=place, children);
            }
        }
    }

    /// The element that one is for if only a style sheet has it, and else the one that it is in.
    pub fn owner(&self, at: usize) -> Option<usize> {
        let node = &self.nodes[at];
        node.owner.or(node.parent)
    }

    /// The language that an element says it has, or one around it.
    pub fn language(&self, at: usize) -> Option<&str> {
        let mut around = std::iter::successors(Some(at), |&at| self.nodes[at].parent)
            .filter_map(|at| self.element(at));
        around.find_map(|one| one.get("lang").or_else(|| one.get("xml:lang")))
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
        if let Some(parent) = self.owner(at).filter(|_| element.is_generated()) {
            return format!("`{}` of {}", element.name, self.tag(parent));
        }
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
        owner: None,
        number: 0,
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
