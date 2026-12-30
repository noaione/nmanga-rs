//! Values that a book gives a name: `--name: value`, and `var(--name)` where it is used.

use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use cssparser::{ParseError, Parser, Token};

type Parsed<T> = Result<T, ParseError<()>>;

/// A few names that stand for each other can make a text of any length.
const MOST: usize = 1 << 16;

/// The values that an element has, with those of the elements around it.
pub type Variables = Rc<HashMap<String, String>>;

/// Whether some of `text` is only known for an element, or none if that part is not written as it should be.
pub fn has_name(text: &str) -> Option<bool> {
    let lower = text.to_ascii_lowercase();
    if !lower.contains("var(") && !lower.contains("env(") {
        return Some(false);
    }
    let mut out = Filled::default();
    copy(
        &mut Parser::new(text),
        &mut |_| Some(String::new()),
        &mut out,
        0,
    )
    .ok()?;
    Some(out.any)
}

/// The values for an element which has `own` ones, the strongest last.
pub fn variables<'a>(
    around: &Variables,
    own: impl Iterator<Item = (&'a str, &'a str)>,
) -> Variables {
    let mut raw = HashMap::new();
    for (name, value) in own {
        raw.insert(name, value);
    }
    if raw.is_empty() {
        return Rc::clone(around);
    }
    let mut all = Finder {
        around,
        raw,
        open: Vec::new(),
        found: HashMap::new(),
        circle: BTreeSet::new(),
    };
    let names: Vec<&str> = all.raw.keys().copied().collect();
    for name in names {
        all.find(name);
    }
    let mut new = HashMap::clone(around);
    for (name, value) in all.found {
        match value {
            Some(value) => new.insert(name, value),
            None => new.remove(&name),
        };
    }
    Rc::new(new)
}

/// `text` with the values in it, or none if one of them has none.
pub fn filled(text: &str, variables: &Variables) -> Option<String> {
    fill(text, &mut |name| variables.get(name).cloned())
}

struct Finder<'a> {
    around: &'a Variables,
    raw: HashMap<&'a str, &'a str>,
    /// The names that are looked for right now, each for the one before it.
    open: Vec<String>,
    found: HashMap<String, Option<String>>,
    /// Those that need themselves, which have no value.
    circle: BTreeSet<String>,
}

impl Finder<'_> {
    fn find(&mut self, name: &str) -> Option<String> {
        if let Some(value) = self.found.get(name) {
            return value.clone();
        }
        let Some(&text) = self.raw.get(name) else {
            return self.around.get(name).cloned();
        };
        if let Some(from) = self.open.iter().position(|one| one == name) {
            self.circle.extend(self.open[from..].iter().cloned());
            return None;
        }
        // Each needs some of the stack.
        if self.open.len() > 32 {
            return None;
        }
        self.open.push(name.to_owned());
        let value = match text.to_ascii_lowercase().as_str() {
            "initial" => None,
            "inherit" | "unset" | "revert" | "revert-layer" => self.around.get(name).cloned(),
            _ => fill(text, &mut |name| self.find(name)),
        };
        self.open.pop();
        let value = value.filter(|_| !self.circle.contains(name));
        self.found.insert(name.to_owned(), value.clone());
        value
    }
}

#[derive(Default)]
struct Filled {
    text: String,
    /// Whether there was any name in it.
    any: bool,
}

fn fill(text: &str, find: &mut dyn FnMut(&str) -> Option<String>) -> Option<String> {
    let mut out = Filled::default();
    copy(&mut Parser::new(text), find, &mut out, 0).ok()?;
    Some(out.text)
}

fn copy(
    input: &mut Parser,
    find: &mut dyn FnMut(&str) -> Option<String>,
    out: &mut Filled,
    depth: usize,
) -> Parsed<()> {
    if depth > 32 {
        return Err(input.new_error_for_next_token());
    }
    loop {
        if out.text.len() > MOST {
            return Err(input.new_error_for_next_token());
        }
        let start = input.position();
        let Ok(token) = input.next_including_whitespace_and_comments().cloned() else {
            return Ok(());
        };
        let end = match token {
            Token::Function(name)
                if name.eq_ignore_ascii_case("var") || name.eq_ignore_ascii_case("env") =>
            {
                let is_own = name.eq_ignore_ascii_case("var");
                let value = input.parse_nested_block(|input| one(input, is_own, find, depth))?;
                out.any = true;
                // So that it does not become a part of what is next to it.
                out.text.push_str("/**/");
                out.text.push_str(&value);
                out.text.push_str("/**/");
                continue;
            }
            Token::Function(_) | Token::ParenthesisBlock => ')',
            Token::SquareBracketBlock => ']',
            Token::CurlyBracketBlock => '}',
            Token::BadString(_) | Token::BadUrl(_) => {
                return Err(input.new_error_for_next_token());
            }
            _ => {
                out.text.push_str(input.slice_from(start));
                continue;
            }
        };
        out.text.push_str(input.slice_from(start));
        input.parse_nested_block(|input| copy(input, find, out, depth + 1))?;
        out.text.push(end);
    }
}

/// What is there for a `var()` or `env()`, from after its bracket.
fn one(
    input: &mut Parser,
    is_own: bool,
    find: &mut dyn FnMut(&str) -> Option<String>,
    depth: usize,
) -> Parsed<String> {
    let name = input.expect_ident()?.as_ref().to_owned();
    if is_own && !name.starts_with("--") {
        return Err(input.new_error_for_next_token());
    }
    let has_other = input.try_parse(|input| input.expect_comma()).is_ok();
    if !has_other {
        input.expect_exhausted()?;
    }
    let value = match is_own {
        true => find(&name),
        // No part of a page is behind something of the reader.
        false => name
            .starts_with("safe-area-inset-")
            .then(|| "0px".to_owned()),
    };
    let mut other = Filled::default();
    if has_other {
        // It has to be read either way, but can only be needed without the first one.
        match value {
            Some(_) => while input.next().is_ok() {},
            None => copy(input, find, &mut other, depth + 1)?,
        }
    }
    match value {
        Some(value) => Ok(value),
        None if has_other => Ok(other.text.trim().to_owned()),
        None => Err(input.new_error_for_next_token()),
    }
}
