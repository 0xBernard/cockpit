//! Import bindings come from syntax nodes, never from comments or string searches.
use super::parse::Import;
use tree_sitter::Node;

pub(super) fn extract(node: Node, source: &str, line: usize, out: &mut Vec<Import>) {
    if !matches!(
        node.kind(),
        "import_statement"
            | "import_from_statement"
            | "import_spec"
            | "use_declaration"
            | "export_statement"
    ) {
        return;
    }
    let raw = |n: Node| &source[n.byte_range()];
    let reexport = node.kind() == "export_statement"
        || (node.kind() == "use_declaration"
            && node
                .named_child(0)
                .is_some_and(|n| n.kind() == "visibility_modifier"))
        || (node.kind() == "import_from_statement"
            && node.parent().is_some_and(|n| n.kind() == "module"));
    let mut add = |module: &str, name: &str, alias: &str| {
        let valid = |s: &str| {
            s.len() <= 128
                && s.chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '#' | '.' | '*'))
        };
        if valid(alias) {
            // ES modules may use arbitrary URLs or inline data. Retain the
            // binding to prevent fallback by name without caching the URL.
            let module = if module.len() <= 512
                && !module.starts_with("//")
                && module.replace("::", "").chars().all(|c| {
                    c.is_alphanumeric()
                        || matches!(c, '_' | '-' | '.' | '/' | '$' | '@' | '#' | ' ')
                }) {
                module
            } else {
                "<external>"
            };
            let name = if valid(name) { name } else { "" };
            out.push(Import {
                module: module.into(),
                name: name.into(),
                alias: alias.into(),
                line,
                reexport,
            });
        }
    };
    if let Some(path) = node.child_by_field_name("source") {
        // JS and TS, including re-exports and side-effect-only imports.
        let module = raw(path).trim_matches(['\'', '"']);
        let mut imported = false;
        let mut cursor = node.walk();
        for clause in node.named_children(&mut cursor) {
            match clause.kind() {
                "import_clause" => {
                    let mut children = clause.walk();
                    for binding in clause.named_children(&mut children) {
                        match binding.kind() {
                            "named_imports" => {
                                let mut items = binding.walk();
                                for spec in binding.named_children(&mut items) {
                                    if let Some(name) = spec.child_by_field_name("name") {
                                        add(
                                            module,
                                            raw(name),
                                            raw(spec.child_by_field_name("alias").unwrap_or(name)),
                                        );
                                        imported = true;
                                    }
                                }
                            }
                            "namespace_import" => {
                                if let Some(alias) = binding.named_child(0) {
                                    add(module, "", raw(alias));
                                    imported = true;
                                }
                            }
                            "identifier" => {
                                add(module, "default", raw(binding));
                                imported = true;
                            }
                            _ => {}
                        }
                    }
                }
                "export_clause" => {
                    let mut items = clause.walk();
                    for spec in clause.named_children(&mut items) {
                        if let Some(name) = spec.child_by_field_name("name") {
                            add(
                                module,
                                raw(name),
                                raw(spec.child_by_field_name("alias").unwrap_or(name)),
                            );
                            imported = true;
                        }
                    }
                }
                _ => {}
            }
        }
        if !imported && reexport && node.child(1).is_some_and(|n| n.kind() == "*") {
            add(module, "*", "*");
        } else if !imported {
            add(module, "", "");
        }
        return;
    }
    match node.kind() {
        "import_statement" | "import_from_statement" => {
            let module = node.child_by_field_name("module_name").map(raw);
            let mut cursor = node.walk();
            for spec in node.children_by_field_name("name", &mut cursor) {
                let name = raw(spec.child_by_field_name("name").unwrap_or(spec));
                let alias = spec.child_by_field_name("alias").map(raw).unwrap_or(name);
                if let Some(m) = module {
                    add(m, name, alias);
                } else {
                    add(name, "", alias);
                }
            }
            if let Some(m) = module {
                if raw(node).trim_end().ends_with('*') {
                    add(m, "*", "*");
                }
            }
        }
        "import_spec" => {
            if let Some(path) = node.child_by_field_name("path") {
                let module = raw(path).trim_matches(['"', char::from(96)]);
                add(
                    module,
                    "",
                    node.child_by_field_name("name")
                        .map(raw)
                        .unwrap_or_else(|| module.rsplit('/').next().unwrap_or(module)),
                );
            }
        }
        "use_declaration" => {
            // Rust grouped and nested use trees. Bound accumulated prefixes, even for broken syntax.
            let Some(root) = node.child_by_field_name("argument") else {
                return;
            };
            let mut pending = vec![(root, String::new())];
            while let Some((item, mut prefix)) = pending.pop() {
                if prefix.len() > 512 {
                    continue;
                }
                match item.kind() {
                    "scoped_use_list" => {
                        if let Some(path) = item.child_by_field_name("path") {
                            if path.byte_range().len() > 512 {
                                continue;
                            }
                            prefix.push_str(raw(path));
                            prefix.push_str("::");
                        }
                        if let Some(list) = item.child_by_field_name("list") {
                            pending.push((list, prefix));
                        }
                    }
                    "use_list" => {
                        let mut children = item.walk();
                        for sub in item.named_children(&mut children) {
                            pending.push((sub, prefix.clone()));
                        }
                    }
                    "identifier" | "scoped_identifier" | "self" | "use_as_clause"
                    | "use_wildcard" => {
                        let path = item
                            .child_by_field_name("path")
                            .filter(|_| item.kind() == "use_as_clause")
                            .unwrap_or(item);
                        if path.byte_range().len() > 512 {
                            continue;
                        }
                        prefix.push_str(raw(path));
                        let full = prefix.strip_suffix("::self").unwrap_or(&prefix);
                        let (module, name) = full.rsplit_once("::").unwrap_or(("", full));
                        let alias = item.child_by_field_name("alias").map(raw).unwrap_or(name);
                        add(module, name, alias);
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}
