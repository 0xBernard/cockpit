//! Only retain source locations, names and structural relationships.
use super::{check_cancel, imports, Cancellation};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, ops::ControlFlow, sync::LazyLock};
use tree_sitter::{Language, Node, ParseOptions, Parser};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Family {
    Rust,
    Python,
    Go,
    Web,
}

pub(super) fn language(ext: &str) -> Option<(Family, Language)> {
    Some(match ext {
        "rs" => (Family::Rust, tree_sitter_rust::LANGUAGE.into()),
        "py" | "pyi" => (Family::Python, tree_sitter_python::LANGUAGE.into()),
        "go" => (Family::Go, tree_sitter_go::LANGUAGE.into()),
        "js" | "jsx" | "mjs" | "cjs" => (Family::Web, tree_sitter_javascript::LANGUAGE.into()),
        "ts" | "mts" | "cts" | "svelte" => (
            Family::Web,
            tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        ),
        "tsx" => (Family::Web, tree_sitter_typescript::LANGUAGE_TSX.into()),
        _ => return None,
    })
}

#[derive(Serialize, Deserialize)]
pub(super) struct Definition {
    pub kind: String,
    pub name: String,
    pub owner: String,
    pub line: usize,
    pub test: bool,
    pub default_export: bool,
}

impl Definition {
    pub fn qualified(&self) -> String {
        if self.owner.is_empty() {
            self.name.clone()
        } else {
            format!("{}::{}", self.owner, self.name)
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Reference {
    pub name: String,
    pub qualifier: String,
    pub line: usize,
    pub caller: Option<usize>,
    pub is_type: bool,
    // A dynamic receiver must never bind to an unrelated function by name alone.
    pub member: bool,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Import {
    pub module: String,
    pub name: String,
    pub alias: String,
    pub line: usize,
    pub reexport: bool,
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Symbols {
    pub definitions: Vec<Definition>,
    pub references: Vec<Reference>,
    pub imports: Vec<Import>,
}

impl Symbols {
    pub fn len(&self) -> usize {
        self.definitions.len() + self.references.len() + self.imports.len()
    }
}

fn definition(node: Node) -> Option<(&'static str, Node)> {
    let kind = match node.kind() {
        "function_item"
        | "function_signature_item"
        | "function_definition"
        | "function_declaration"
        | "generator_function_declaration"
        | "function_signature" => "fn",
        "method_definition" | "method_declaration" | "method_signature" => "method",
        "variable_declarator" => match node.child_by_field_name("value")?.kind() {
            "arrow_function" | "function_expression" | "generator_function" => "fn",
            _ => return None,
        },
        "class_definition" | "class_declaration" | "abstract_class_declaration" => "class",
        "type_item" | "type_alias_declaration" | "type_spec" | "type_alias" => "type",
        "struct_item" => "struct",
        "enum_item" | "enum_declaration" => "enum",
        "interface_declaration" => "interface",
        "trait_item" => "trait",
        "mod_item" => "mod",
        "const_item" | "static_item" => "const",
        _ => return None,
    };
    Some((kind, node.child_by_field_name("name")?))
}

fn text<'a>(node: Node, source: &'a str) -> Option<&'a str> {
    let s = source.get(node.byte_range())?;
    // A receiver can be an arbitrary expression containing literals. Persist
    // only identifiers and simple member paths, never the expression text.
    (s.len() <= 128
        && !s.is_empty()
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '#' | ':' | '.')))
    .then_some(s)
}

fn type_name<'a>(node: Node, source: &'a str) -> Option<&'a str> {
    let raw = source.get(node.byte_range())?;
    if raw.len() > 256 {
        return None;
    }
    raw.split(['<', '['])
        .next()?
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .rfind(|s| !s.is_empty())
}

fn target(node: Node) -> Option<(Node, Option<Node>, bool)> {
    let mut callee = match node.kind() {
        "call" | "call_expression" => node.child_by_field_name("function")?,
        "new_expression" => node.child_by_field_name("constructor")?,
        "type_identifier" => {
            let parent = node.parent()?;
            if definition(parent).is_some_and(|(_, name)| name == node) {
                return None;
            }
            return Some((node, parent.child_by_field_name("path"), false));
        }
        _ => return None,
    };
    if callee.kind() == "generic_function" {
        callee = callee.child_by_field_name("function")?;
    }
    let (name, qualifier) = match callee.kind() {
        "identifier" | "type_identifier" => return Some((callee, None, false)),
        "scoped_identifier" => {
            return Some((
                callee.child_by_field_name("name")?,
                callee.child_by_field_name("path"),
                false,
            ))
        }
        "field_expression" => ("field", "value"),
        "selector_expression" => ("field", "operand"),
        "member_expression" => ("property", "object"),
        "attribute" => ("attribute", "object"),
        _ => return None,
    };
    Some((
        callee.child_by_field_name(name)?,
        callee.child_by_field_name(qualifier),
        true,
    ))
}

fn is_test(node: Node, name: &str, source: &str) -> bool {
    match node.kind() {
        "function_definition" => name.starts_with("test_"),
        "function_declaration" => name.starts_with("Test") || name.starts_with("Benchmark"),
        "function_item" => {
            let mut prev = node.prev_named_sibling();
            while let Some(attr) = prev.filter(|n| n.kind() == "attribute_item") {
                let raw = &source[attr.byte_range()];
                if raw == "#[test]" || raw.contains("::test]") || raw.contains("::test(") {
                    return true;
                }
                prev = attr.prev_named_sibling();
            }
            false
        }
        _ => false,
    }
}

pub(super) fn parse(
    language: &Language,
    svelte: bool,
    source: &str,
    cancel: &Cancellation,
) -> Result<Symbols, String> {
    let mut parser = Parser::new();
    parser.set_language(language).map_err(|e| e.to_string())?;
    let mut symbols = Symbols::default();
    if svelte {
        static SCRIPT: LazyLock<regex::Regex> =
            LazyLock::new(|| regex::Regex::new(r"(?is)<script\b[^>]*>(.*?)</script\s*>").unwrap());
        let mut previous = 0;
        let mut lines = 0;
        for capture in SCRIPT.captures_iter(source) {
            let script = capture.get(1).unwrap();
            lines += source[previous..script.start()].matches('\n').count();
            previous = script.start();
            extract(&mut parser, script.as_str(), lines, &mut symbols, cancel)?;
        }
    } else {
        extract(&mut parser, source, 0, &mut symbols, cancel)?;
    }
    Ok(symbols)
}

struct Scope {
    id: usize,
    owner: String,
    caller: Option<usize>,
}

fn extract(
    parser: &mut Parser,
    source: &str,
    offset: usize,
    symbols: &mut Symbols,
    cancel: &Cancellation,
) -> Result<(), String> {
    let mut progress = |_: &tree_sitter::ParseState| {
        if cancel.is_closed() {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    let tree = parser
        .parse_with_options(
            &mut |byte, _| source.as_bytes().get(byte..).unwrap_or_default(),
            None,
            Some(ParseOptions::new().progress_callback(&mut progress)),
        )
        .ok_or("code parsing cancelled")?;
    let mut cursor = tree.walk();
    let mut scopes: Vec<Scope> = Vec::new();
    let mut bindings = HashMap::new();
    loop {
        check_cancel(cancel)?;
        if symbols.len() > super::MAX_SYMBOLS {
            break;
        }
        let node = cursor.node();
        let owner = scopes.last().map(|s| s.owner.as_str()).unwrap_or("");
        let caller = scopes.last().and_then(|s| s.caller);
        let line = offset + node.start_position().row + 1;
        if node.kind() == "impl_item" {
            if let Some(ty) = node
                .child_by_field_name("type")
                .and_then(|n| type_name(n, source))
            {
                scopes.push(Scope {
                    id: node.id(),
                    owner: ty.into(),
                    caller,
                });
            }
        } else if let Some((kind, name_node)) = definition(node) {
            if let Some(name) = text(name_node, source) {
                let owner = node
                    .child_by_field_name("receiver")
                    .and_then(|n| type_name(n, source))
                    .unwrap_or(owner);
                let def = Definition {
                    kind: kind.into(),
                    name: name.into(),
                    owner: owner.into(),
                    line: offset + name_node.start_position().row + 1,
                    test: is_test(node, name, source),
                    default_export: node.parent().is_some_and(|n| {
                        n.kind() == "export_statement"
                            && source[n.start_byte()..node.start_byte()].contains("default")
                    }),
                };
                let mut qualified = def.qualified();
                if qualified.len() > 384 {
                    qualified = name.to_owned();
                }
                scopes.push(Scope {
                    id: node.id(),
                    owner: qualified,
                    caller: Some(symbols.definitions.len()),
                });
                symbols.definitions.push(def);
            }
        } else if matches!(
            node.kind(),
            "parameter"
                | "parameter_declaration"
                | "required_parameter"
                | "optional_parameter"
                | "typed_parameter"
                | "let_declaration"
                | "variable_declarator"
        ) {
            let var = node
                .child_by_field_name("pattern")
                .or_else(|| node.child_by_field_name("name"))
                .or_else(|| node.named_child(0));
            let ty = node.child_by_field_name("type").or_else(|| {
                let val = node.child_by_field_name("value")?;
                (val.kind() == "new_expression")
                    .then(|| val.child_by_field_name("constructor"))
                    .flatten()
            });
            if let (Some(var), Some(ty)) = (
                var.and_then(|n| text(n, source)),
                ty.and_then(|n| type_name(n, source)),
            ) {
                bindings.insert((caller, var), ty);
            }
        } else if let Some((name_node, qualifier, member)) = target(node) {
            if let Some(name) = text(name_node, source) {
                let raw = qualifier.and_then(|n| text(n, source)).unwrap_or("");
                let qualifier = match raw {
                    "self" | "Self" | "this" => caller
                        .map(|i| symbols.definitions[i].owner.as_str())
                        .unwrap_or(raw),
                    _ if member => bindings.get(&(caller, raw)).copied().unwrap_or(raw),
                    _ => raw,
                };
                if matches!(name, "test" | "it")
                    && node.kind() == "call_expression"
                    && node
                        .child_by_field_name("arguments")
                        .and_then(|args| args.named_child(1))
                        .is_some_and(|n| {
                            matches!(n.kind(), "arrow_function" | "function_expression")
                        })
                {
                    scopes.push(Scope {
                        id: node.id(),
                        owner: owner.into(),
                        caller: Some(symbols.definitions.len()),
                    });
                    symbols.definitions.push(Definition {
                        kind: "test".into(),
                        name: format!("{name}@{line}"),
                        owner: String::new(),
                        line,
                        test: true,
                        default_export: false,
                    });
                } else {
                    symbols.references.push(Reference {
                        name: name.into(),
                        qualifier: qualifier.into(),
                        member,
                        line: offset + name_node.start_position().row + 1,
                        caller,
                        is_type: node.kind() == "type_identifier",
                    });
                }
            }
        } else {
            imports::extract(node, source, line, &mut symbols.imports);
        }
        // Walk iteratively, including erroneous/incomplete code, to avoid unbounded recursion.
        if cursor.goto_first_child() {
            continue;
        }
        loop {
            if scopes.last().is_some_and(|s| s.id == cursor.node().id()) {
                scopes.pop();
            }
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return Ok(());
            }
        }
    }
    Ok(())
}
