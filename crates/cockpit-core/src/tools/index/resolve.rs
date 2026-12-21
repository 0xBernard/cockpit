//! Resolve names within the visible project. A missing import or a dynamic
//! receiver isn't evidence for an arbitrary definition elsewhere in the tree.
use super::{
    check_cancel,
    graph::{Evidence, Graph, Id, Relation},
    parse::{Family, Import, Reference},
    Cancellation, MAX_SYMBOLS,
};
use std::collections::{HashMap, HashSet};

fn directory(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

fn join(base: &str, tail: &str) -> String {
    let mut parts = Vec::new();
    for part in base.split('/').chain(tail.split('/')) {
        match part {
            "." | "" => {}
            ".." => {
                if parts.pop().is_none() {
                    return "../".into();
                }
            }
            _ => parts.push(part),
        }
    }
    parts.join("/")
}

fn module_path(path: &str, family: Family) -> String {
    let stem = path.rsplit_once('.').map_or(path, |(stem, _)| stem);
    let name = stem.rsplit('/').next().unwrap_or(stem);
    match (family, name) {
        (Family::Go, _) | (Family::Rust, "lib" | "main" | "mod") | (Family::Python, "__init__") => {
            directory(path).into()
        }
        _ => stem.into(),
    }
}

struct Modules {
    keys: HashMap<(Family, String), Vec<usize>>,
    paths: Vec<String>,
    // Re-exported name -> index in this file's import list. None is ambiguous.
    exports: Vec<HashMap<String, Option<usize>>>,
}

impl Modules {
    fn new(graph: &Graph) -> Self {
        let mut modules = Self {
            keys: HashMap::new(),
            paths: Vec::new(),
            exports: Vec::new(),
        };
        for (file, source) in graph.files.iter().enumerate() {
            let path = module_path(&source.path, source.family);
            modules
                .keys
                .entry((source.family, path.clone()))
                .or_default()
                .push(file);
            modules.paths.push(path);
            let mut exports = HashMap::new();
            for (i, import) in source.symbols.imports.iter().enumerate() {
                if import.reexport && !import.alias.is_empty() {
                    exports
                        .entry(import.alias.clone())
                        .and_modify(|slot| *slot = None)
                        .or_insert(Some(i));
                }
            }
            modules.exports.push(exports);
        }
        modules
    }

    fn lookup(&self, graph: &Graph, file: usize, query: &str) -> &[usize] {
        let source = &graph.files[file];
        let dir = directory(&source.path);
        let mut candidates = Vec::new();
        match source.family {
            Family::Rust => {
                let (prefix, rest) = query.split_once("::").unwrap_or((query, ""));
                let rest = rest.replace("::", "/");
                let module = &self.paths[file];
                match prefix {
                    "crate" => {
                        let root = source
                            .path
                            .rsplit_once("/src/")
                            .map(|(base, _)| join(base, "src"))
                            .unwrap_or_else(|| {
                                if source.path.starts_with("src/") {
                                    "src".into()
                                } else {
                                    String::new()
                                }
                            });
                        candidates.push(join(&root, &rest));
                    }
                    "super" => {
                        let mut base = directory(module);
                        let mut tail = rest.as_str();
                        while let Some(next) = tail.strip_prefix("super/") {
                            base = directory(base);
                            tail = next;
                        }
                        candidates.push(join(base, tail));
                    }
                    "self" => candidates.push(join(module, &rest)),
                    _ => {
                        let relative = query.replace("::", "/");
                        candidates.push(join(module, &relative));
                        candidates.push(join(dir, &relative));
                        candidates.push(relative);
                    }
                }
            }
            Family::Web => {
                let base = source.path.rsplit_once("/src/").map_or("", |(p, _)| p);
                let path = if query.starts_with('.') {
                    join(dir, query)
                } else if let Some(rest) = query.strip_prefix("$lib/") {
                    join(&join(base, "src/lib"), rest)
                } else if let Some(rest) = query.strip_prefix("@/") {
                    join(&join(base, "src"), rest)
                } else {
                    return &[];
                };
                let stem = match path.rsplit_once('.') {
                    Some((
                        stem,
                        "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "svelte" | "mts" | "cts",
                    )) => stem,
                    _ => &path,
                };
                candidates.push(stem.to_owned());
                candidates.push(join(stem, "index"));
            }
            Family::Python => {
                let tail = query.trim_start_matches('.');
                let dots = query.len() - tail.len();
                let name = tail.replace('.', "/");
                if dots > 0 {
                    let mut base = dir;
                    for _ in 1..dots {
                        base = directory(base);
                    }
                    candidates.push(join(base, &name));
                } else {
                    candidates.push(name.clone());
                    candidates.push(join("src", &name));
                    candidates.push(join(dir, &name));
                }
            }
            Family::Go => {
                let parts: Vec<_> = query.split('/').collect();
                for start in 0..parts.len().min(12) {
                    candidates.push(parts[start..].join("/"));
                }
            }
        }
        for candidate in candidates {
            if let Some(ids) = self.keys.get(&(source.family, candidate)) {
                return ids;
            }
        }
        &[]
    }

    // Follow one unambiguous export at each step. The hop bound also handles
    // cyclical barrels without retaining references outside this snapshot.
    fn exported(&self, graph: &Graph, files: &[usize], name: &str, depth: usize) -> Option<Id> {
        let family = graph.files[*files.first()?].family;
        let default = family == Family::Web && name == "default";
        let direct = if default {
            unique(
                files
                    .iter()
                    .flat_map(|&f| graph.ids(f))
                    .filter(|&id| graph.definition(id).unwrap().default_export),
            )
        } else {
            find(graph, family, name, files, "")
        };
        if direct.is_some() || depth >= 8 || files.len() != 1 {
            return direct;
        }
        let file = files[0];
        let exports = &self.exports[file];
        let named = exports.get(name);
        let index = match named {
            Some(slot) => (*slot)?,
            None if !default => (*exports.get("*")?)?,
            None => return None,
        };
        let import = &graph.files[file].symbols.imports[index];
        let target = self.lookup(graph, file, &import.module);
        let original = if import.name == "*" {
            name
        } else {
            &import.name
        };
        self.exported(graph, target, original, depth + 1)
    }
}

fn unique(mut ids: impl Iterator<Item = Id>) -> Option<Id> {
    let first = ids.next()?;
    ids.next().is_none().then_some(first)
}

fn find(graph: &Graph, family: Family, name: &str, files: &[usize], owner: &str) -> Option<Id> {
    let mut ids = graph.names.get(&(family, name.to_owned()))?.as_slice();
    // Name lists and file ranges share source order. Restrict common names
    // like "new" or "get" before walking candidates for every call site.
    if let (Some(&first), Some(&last)) = (files.first(), files.last()) {
        let start = ids.partition_point(|&id| id < graph.ranges[first].start);
        let end = ids.partition_point(|&id| id < graph.ranges[last].end);
        ids = &ids[start..end];
    }
    unique(ids.iter().copied().filter(|&id| {
        let file = graph.nodes[id].file;
        (files.is_empty() || files.binary_search(&file).is_ok())
            && graph.definition(id).is_some_and(|d| {
                d.owner == owner
                    || (!owner.is_empty() && d.owner.rsplit("::").next() == Some(owner))
            })
    }))
}

#[derive(Default)]
struct Binding<'a> {
    files: &'a [usize],
    symbol: Option<Id>,
}

fn bind<'a>(graph: &Graph, modules: &'a Modules, file: usize, import: &Import) -> Binding<'a> {
    if import.module == "<external>" {
        return Binding::default();
    }
    let family = graph.files[file].family;
    let mut files = modules.lookup(graph, file, &import.module);
    let mut symbol = None;
    if !import.name.is_empty() && import.name != "*" {
        symbol = modules.exported(graph, files, &import.name, 0);
        if symbol.is_none() && matches!(family, Family::Rust | Family::Python) {
            let separator = if family == Family::Rust { "::" } else { "." };
            let module = if import.module.ends_with('.') || import.module.is_empty() {
                format!("{}{}", import.module, import.name)
            } else {
                format!("{}{separator}{}", import.module, import.name)
            };
            let child = modules.lookup(graph, file, &module);
            if !child.is_empty() {
                files = child;
            }
        }
    }
    Binding { files, symbol }
}

fn resolve(
    graph: &Graph,
    modules: &Modules,
    file: usize,
    site: &Reference,
    bindings: &HashMap<&str, Binding>,
    wildcards: &[usize],
) -> Option<(Id, Evidence)> {
    let source = &graph.files[file];
    let family = source.family;
    let name = &site.name;
    let candidates = graph.names.get(&(family, name.clone()));
    let q = &site.qualifier;
    if !q.is_empty() {
        if let Some(binding) = bindings.get(q.as_str()) {
            if binding.files.is_empty() {
                return None;
            }
            let resolved = if let Some(ty) = binding.symbol {
                find(
                    graph,
                    family,
                    name,
                    &[graph.nodes[ty].file],
                    &graph.definition(ty)?.name,
                )
            } else {
                modules.exported(graph, binding.files, name, 0)
            };
            return resolved.map(|id| (id, Evidence::Import));
        }
        let module = modules.lookup(graph, file, q);
        if !module.is_empty() {
            return modules
                .exported(graph, module, name, 0)
                .map(|id| (id, Evidence::Qualified));
        }
        candidates?;
        if let Some((path, ty)) = q.rsplit_once("::") {
            let files = modules.lookup(graph, file, path);
            if !files.is_empty() {
                return find(graph, family, name, files, ty).map(|id| (id, Evidence::Qualified));
            }
        }
        if let Some(id) = find(graph, family, name, &[file], q) {
            return Some((id, Evidence::Qualified));
        }
        return find(graph, family, name, &[], q).map(|id| (id, Evidence::Inferred));
    }
    if site.member {
        return None;
    }
    if let Some(binding) = bindings.get(name.as_str()) {
        return binding.symbol.map(|id| (id, Evidence::Import));
    }
    let candidates = candidates?;
    if let Some(caller) = site.caller.and_then(|i| source.symbols.definitions.get(i)) {
        let qualified = caller.qualified();
        if let Some(id) = find(graph, family, name, &[file], &qualified) {
            return Some((id, Evidence::Local));
        }
        if !caller.owner.is_empty() {
            if let Some(id) = find(graph, family, name, &[file], &caller.owner) {
                return Some((id, Evidence::Local));
            }
        }
    }
    if let Some(id) = find(graph, family, name, &[file], "") {
        return Some((id, Evidence::Local));
    }
    if !wildcards.is_empty() {
        if let Some(id) = find(graph, family, name, wildcards, "") {
            return Some((id, Evidence::Import));
        }
    }
    if family == Family::Go {
        let package = &modules.keys[&(family, modules.paths[file].clone())];
        return find(graph, family, name, package, "").map(|id| (id, Evidence::Local));
    }
    if let [id] = candidates.as_slice() {
        if graph.definition(*id).is_some_and(|d| d.owner.is_empty()) {
            return Some((*id, Evidence::Inferred));
        }
    }
    None
}

pub(super) fn link(graph: &mut Graph, cancel: &Cancellation) -> Result<(), String> {
    let modules = Modules::new(graph);
    let mut remaining = MAX_SYMBOLS;
    for file in 0..graph.files.len() {
        check_cancel(cancel)?;
        let symbols = graph.files[file].symbols.clone();
        let root = graph.ranges[file].start;
        let mut bindings = HashMap::<&str, Binding>::new();
        let mut wildcards = Vec::new();
        let mut imported = HashSet::new();
        for import in &symbols.imports {
            check_cancel(cancel)?;
            let binding = bind(graph, &modules, file, import);
            // One package import (notably Go) can expand into many files.
            if binding.files.len() > remaining {
                graph.partial = true;
                return Ok(());
            }
            remaining -= binding.files.len();
            for &target in binding.files {
                if target != file && imported.insert(target) {
                    graph.edge(
                        root,
                        graph.ranges[target].start,
                        import.line,
                        Relation::Import,
                        Evidence::Import,
                    );
                }
            }
            if let Some(target) = binding.symbol {
                graph.edge(
                    root,
                    target,
                    import.line,
                    Relation::Import,
                    Evidence::Import,
                );
            }
            if import.reexport && graph.files[file].family == Family::Web {
                // In ES modules an export-from clause does not define a local variable.
                continue;
            }
            if import.alias == "*" {
                wildcards.extend_from_slice(binding.files);
            } else if !import.alias.is_empty() {
                // Multiple bindings for a single local name are ambiguous.
                bindings
                    .entry(&import.alias)
                    .and_modify(|old| *old = Binding::default())
                    .or_insert(binding);
            }
        }
        wildcards.sort_unstable();
        wildcards.dedup();
        for site in &symbols.references {
            check_cancel(cancel)?;
            let caller = site.caller.map_or(root, |idx| root + idx + 1);
            if let Some((id, reason)) = resolve(graph, &modules, file, site, &bindings, &wildcards)
            {
                let relation = if site.is_type {
                    Relation::Type
                } else {
                    Relation::Call
                };
                graph.edge(caller, id, site.line, relation, reason);
            }
        }
    }
    Ok(())
}
