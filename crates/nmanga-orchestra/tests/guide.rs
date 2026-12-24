//! The tables of `docs/orchestra.md` are those of the node descriptions.

use std::fs;

use nmanga_orchestra::{DefaultValue, Gives, NODES, NodeType, Takes};

fn takes(node: &NodeType) -> &'static str {
    match node.takes {
        Takes::Nothing => "nothing",
        Takes::One(None) => "files or images",
        Takes::One(Some(kind)) => kind.name(),
        Takes::Many => "several links of one kind",
    }
}

fn gives(node: &NodeType) -> String {
    let kind = match node.gives {
        Gives::Nothing => "nothing",
        Gives::Kind(kind) => kind.name(),
        Gives::Same => "what came in",
    };
    match node.outputs {
        [] => kind.to_owned(),
        outputs => format!("{kind}, from `{}`", outputs.join("` or `")),
    }
}

fn nodes() -> String {
    let mut table =
        "| node | takes | gives | what it does |\n| --- | --- | --- | --- |\n".to_owned();
    for node in NODES {
        table += &format!(
            "| `{}` | {} | {} | {} |\n",
            node.name,
            takes(node),
            gives(node),
            node.help
        );
    }
    table
}

fn parameters() -> String {
    let mut table = "| node | parameter | takes | default | what it is |\n\
                     | --- | --- | --- | --- | --- |\n"
        .to_owned();
    for node in NODES {
        for param in node.params {
            let default = match param.default {
                DefaultValue::Required => "required".to_owned(),
                DefaultValue::Unset => String::new(),
                DefaultValue::Bool(on) => format!("`{on}`"),
                DefaultValue::Int(number) => format!("`{number}`"),
                DefaultValue::Float(number) => format!("`{number:?}`"),
                DefaultValue::Word(word) => format!("`{word}`"),
                DefaultValue::Book(what) => what.to_owned(),
            };
            table += &format!(
                "| `{}` | `{}` | {} | {default} | {} |\n",
                node.name,
                param.name,
                param.kind.takes(),
                param.help
            );
        }
    }
    table
}

#[test]
fn the_guide_describes_every_node() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/orchestra.md");
    let guide = fs::read_to_string(path).unwrap().replace("\r\n", "\n");
    for table in [nodes(), parameters()] {
        // With the empty line after it, so that there is no row too many.
        assert!(
            guide.contains(&format!("{table}\n")),
            "the guide should have this table:\n\n{table}"
        );
    }
}
