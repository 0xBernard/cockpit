use super::{
    super::{number, string},
    graph::{Edge, Graph, Id, Relation},
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    cmp::Reverse,
    collections::{HashSet, VecDeque},
    fmt::Write,
};

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Operation {
    Search,
    Overview,
    Definition,
    Callers,
    Callees,
    References,
    Impact,
    Path,
    Tests,
    Outline,
    Importers,
}

pub(super) struct Request {
    op: Operation,
    query: String,
    to: String,
    depth: usize,
    limit: usize,
    bytes: usize,
}

struct Output {
    text: String,
    bytes: usize,
    remaining: usize,
}

impl Output {
    // Keep the definition when its list of example edges would overflow.
    // Rows and prompts are budgeted in bytes (four per estimated token).
    fn append(&mut self, line: &str) -> bool {
        const OMITTED: &str = "\n… more results omitted";
        if self.text.len() + OMITTED.len() >= self.bytes {
            self.text.push_str(OMITTED);
            return false;
        }
        let room = self
            .bytes
            .saturating_sub(self.text.len() + OMITTED.len() + 1);
        if !self.text.is_empty() && !self.text.ends_with('\n') {
            self.text.push('\n');
        }
        if line.len() > room {
            let prefix = &line[..line.floor_char_boundary(room)];
            self.text
                .push_str(prefix.rsplit_once('\n').map_or(prefix, |(full, _)| full));
            self.text.push_str(OMITTED);
            return false;
        }
        self.text.push_str(line);
        true
    }

    fn row(&mut self, line: &str) -> bool {
        if self.remaining == 0 {
            self.text.push_str("\n… more results omitted");
            return false;
        }
        self.remaining -= 1;
        self.append(line)
    }
}

impl Request {
    pub fn parse(args: &Value) -> Result<Self, String> {
        let op = match args.get("operation") {
            None => Operation::Search,
            Some(value) => {
                serde_json::from_value(value.clone()).map_err(|_| "unknown CodeIndex operation")?
            }
        };
        let get = |key| -> Result<String, String> {
            if args.get(key).is_none() {
                return Ok(String::new());
            }
            let text = string(args, key)?.trim();
            if text.len() > 1024 {
                return Err(format!("{key} is too long"));
            }
            Ok(text.replace('\\', "/"))
        };
        let query = get("query")?;
        let to = get("to")?;
        if !matches!(
            op,
            Operation::Search | Operation::Overview | Operation::Outline
        ) && query.is_empty()
        {
            return Err("query must name a symbol or file".into());
        }
        if op == Operation::Path && to.is_empty() {
            return Err("path operation requires a destination in to".into());
        }
        let default_depth = match op {
            Operation::Path => 8,
            Operation::Impact | Operation::Tests => 4,
            _ => 1,
        };
        Ok(Self {
            op,
            query,
            to,
            depth: number(args, "depth", default_depth, 1, 8)?,
            limit: number(args, "limit", 15, 1, 50)?,
            bytes: number(args, "token_budget", 1024, 128, 2048)? * 4,
        })
    }

    pub fn render(&self, g: &Graph) -> Result<String, String> {
        let mut out = Output {
            text: String::new(),
            bytes: self.bytes,
            remaining: self.limit,
        };
        if g.partial {
            out.text.push_str(
                "Partial index (skipped files or size limit). Narrow path or use Grep.\n",
            );
        }
        if matches!(
            self.op,
            Operation::Search | Operation::Overview | Operation::Definition | Operation::Outline
        ) {
            self.list(g, &mut out);
        } else if let Some(start) = select(g, &self.query, &mut out) {
            if self.op == Operation::Path {
                if let Some(end) = select(g, &self.to, &mut out) {
                    if g.definition(start).is_none() || g.definition(end).is_none() {
                        return Err("use two symbols for a directed call path".into());
                    }
                    self.chain(g, start, end, &mut out);
                }
            } else {
                self.traverse(g, start, &mut out);
            }
        }
        Ok(out.text)
    }

    fn list(&self, g: &Graph, out: &mut Output) {
        let query = self.query.to_lowercase();
        let mut results = Vec::new();
        for (file, f) in g.files.iter().enumerate() {
            let path_match = f.path.to_lowercase().contains(&query);
            for id in g.ids(file) {
                let def = g.definition(id).unwrap();
                let name = def.name.to_lowercase();
                let rank =
                    if query.is_empty() || name == query || g.name(id).to_lowercase() == query {
                        0
                    } else if name.starts_with(&query) {
                        1
                    } else if name.contains(&query) || g.name(id).to_lowercase().contains(&query) {
                        2
                    } else if path_match {
                        3
                    } else if g.location(id).to_lowercase() == query
                        || format!("{}::{}", f.path, g.name(id)).to_lowercase() == query
                    {
                        0
                    } else {
                        continue;
                    };
                results.push((rank, id));
            }
        }
        if self.op != Operation::Outline {
            results.sort_by_key(|&(rank, id)| {
                (
                    rank,
                    Reverse(g.nodes[id].rank),
                    Reverse(g.nodes[id].incoming.len()),
                )
            });
        }
        if results.is_empty() {
            out.text
                .push_str("0 matching definitions. Try Grep for text or unsupported languages.");
            return;
        }
        if matches!(self.op, Operation::Search | Operation::Overview) {
            let _ = write!(
                out.text,
                "{} files, {} matching definitions.",
                g.files.len(),
                results.len()
            );
        }
        for (rank, id) in results {
            let node = &g.nodes[id];
            let mut row = g.describe(id);
            if self.op == Operation::Outline || self.op == Operation::Definition {
                if !out.row(&row) {
                    break;
                }
                continue;
            }
            if !node.incoming.is_empty() {
                let _ = write!(row, " ({} refs)", node.incoming.len());
            }
            if self.op == Operation::Search && !query.is_empty() && rank < 3 {
                let mut seen = HashSet::new();
                for edge in node.incoming.iter().filter(|e| seen.insert(e.node)).take(4) {
                    let _ = write!(
                        row,
                        "\n  <- {} {}:{} ({}, {})",
                        g.name(edge.node),
                        g.file(edge.node).path,
                        edge.line,
                        edge.relation.label(),
                        edge.evidence.label()
                    );
                }
                seen.clear();
                for edge in node.outgoing.iter().filter(|e| seen.insert(e.node)).take(6) {
                    let _ = write!(
                        row,
                        "\n  -> {} {} ({}, {})",
                        g.name(edge.node),
                        g.location(edge.node),
                        edge.relation.label(),
                        edge.evidence.label()
                    );
                }
            }
            if !out.row(&row) {
                break;
            }
        }
    }

    fn traverse(&self, g: &Graph, start: Id, out: &mut Output) {
        let reverse = self.op != Operation::Callees;
        let module = g.definition(start).is_none();
        let mut queue = VecDeque::new();
        let mut visited = HashSet::new();
        let mut result_keys = HashSet::new();
        if module {
            for id in g.ranges[g.nodes[start].file].clone() {
                queue.push_back((id, 0));
                visited.insert(id);
            }
        } else {
            queue.push_back((start, 0));
            visited.insert(start);
        }
        if !out.append(&g.describe(start)) {
            return;
        }
        while let Some((id, depth)) = queue.pop_front() {
            if depth >= self.depth {
                continue;
            }
            let edges = if reverse {
                &g.nodes[id].incoming
            } else {
                &g.nodes[id].outgoing
            };
            for edge in edges {
                let next = edge.node;
                let matches = match self.op {
                    Operation::Callers | Operation::Callees => edge.relation == Relation::Call,
                    Operation::Importers => edge.relation == Relation::Import,
                    _ => true,
                };
                if !matches || next == start {
                    continue;
                }
                if visited.insert(next) {
                    queue.push_back((next, depth + 1));
                }
                if self.op == Operation::Tests && !g.is_test(next) {
                    continue;
                }
                let site = if reverse { next } else { id };
                let key = match self.op {
                    Operation::Impact | Operation::Tests | Operation::Importers => (next, 0, 0),
                    _ => (next, site, edge.line),
                };
                if !result_keys.insert(key) {
                    continue;
                }
                let label = if self.op == Operation::Importers {
                    g.file(next).path.clone()
                } else {
                    g.describe(next)
                };
                let site = if reverse {
                    format!("line {}", edge.line)
                } else {
                    format!("{}:{}", g.file(site).path, edge.line)
                };
                let row = format!(
                    "{} {} [{} at {}, {}]",
                    depth + 1,
                    label,
                    edge.relation.label(),
                    site,
                    edge.evidence.label()
                );
                if !out.row(&row) {
                    return;
                }
            }
        }
        if result_keys.is_empty() {
            out.append("No indexed matches. Verify with Grep.");
        }
    }

    fn chain(&self, g: &Graph, start: Id, end: Id, out: &mut Output) {
        let mut queue = VecDeque::from([(start, 0)]);
        let mut parent: Vec<Option<(Id, Edge)>> = vec![None; g.nodes.len()];
        while let Some((id, depth)) = queue.pop_front() {
            if id == end {
                let mut chain = Vec::new();
                let mut cursor = end;
                while let Some((prev, edge)) = parent[cursor] {
                    chain.push((prev, edge));
                    cursor = prev;
                }
                if !out.row(&g.describe(start)) {
                    return;
                }
                for (prev, edge) in chain.into_iter().rev() {
                    if !out.row(&format!(
                        "  -> {} [call at {}:{}, {}]",
                        g.describe(edge.node),
                        g.file(prev).path,
                        edge.line,
                        edge.evidence.label()
                    )) {
                        break;
                    }
                }
                return;
            }
            if depth >= self.depth {
                continue;
            }
            for &edge in &g.nodes[id].outgoing {
                if edge.relation == Relation::Call
                    && edge.node != start
                    && parent[edge.node].is_none()
                {
                    parent[edge.node] = Some((id, edge));
                    queue.push_back((edge.node, depth + 1));
                }
            }
        }
        let _ = write!(out.text, "No indexed call path within {} hops.", self.depth);
    }
}

fn select(g: &Graph, query: &str, out: &mut Output) -> Option<Id> {
    let mut candidates = Vec::new();
    let mut insensitive = Vec::new();
    for (file, f) in g.files.iter().enumerate() {
        if f.path == query {
            return Some(g.ranges[file].start);
        }
        for id in g.ids(file) {
            let def = g.definition(id).unwrap();
            if def.name == query
                || def.qualified() == query
                || (query.contains(':')
                    && (g.location(id) == query
                        || format!("{}::{}", f.path, def.qualified()) == query))
            {
                candidates.push(id);
            } else if def.name.eq_ignore_ascii_case(query)
                || def.qualified().eq_ignore_ascii_case(query)
            {
                insensitive.push(id);
            }
        }
    }
    if candidates.is_empty() {
        candidates = insensitive;
    }
    match candidates.as_slice() {
        [id] => Some(*id),
        [] => {
            out.text
                .push_str("No exact symbol or file. Use definition for a partial name, or Grep.");
            None
        }
        _ => {
            out.text
                .push_str("Ambiguous name. Use file:line or file::Owner::name.");
            for id in candidates {
                if !out.row(&g.describe(id)) {
                    break;
                }
            }
            None
        }
    }
}
