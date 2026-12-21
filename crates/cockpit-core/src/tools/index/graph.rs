//! A graph is always local to one visible file set. IDs are offsets into this
//! snapshot, never cache keys. The first node of each file represents the module.
use super::{
    check_cancel,
    parse::{Definition, Family},
    resolve, Cancellation, SourceFile,
};
use std::{collections::HashMap, ops::Range};

pub(super) type Id = usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Relation {
    Call,
    Type,
    Import,
}

impl Relation {
    pub fn label(self) -> &'static str {
        match self {
            Self::Call => "call",
            Self::Type => "type",
            Self::Import => "import",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Evidence {
    Local,
    Import,
    Qualified,
    Inferred,
}

impl Evidence {
    pub fn label(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Import => "import",
            Self::Qualified => "qualified",
            Self::Inferred => "inferred",
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Edge {
    pub node: Id,
    pub line: usize,
    pub relation: Relation,
    pub evidence: Evidence,
}

#[derive(Default)]
pub(super) struct Node {
    pub file: usize,
    pub incoming: Vec<Edge>,
    pub outgoing: Vec<Edge>,
    pub rank: usize,
}

pub(super) struct Graph {
    pub files: Vec<SourceFile>,
    pub nodes: Vec<Node>,
    pub ranges: Vec<Range<Id>>,
    pub names: HashMap<(Family, String), Vec<Id>>,
    pub partial: bool,
}

impl Graph {
    pub fn build(
        files: Vec<SourceFile>,
        partial: bool,
        cancel: &Cancellation,
    ) -> Result<Self, String> {
        let mut nodes = Vec::new();
        let mut ranges = Vec::new();
        let mut names = HashMap::<_, Vec<_>>::new();
        for (file, source) in files.iter().enumerate() {
            check_cancel(cancel)?;
            let start = nodes.len();
            nodes.push(Node {
                file,
                ..Default::default()
            });
            for def in &source.symbols.definitions {
                names
                    .entry((source.family, def.name.clone()))
                    .or_default()
                    .push(nodes.len());
                nodes.push(Node {
                    file,
                    ..Default::default()
                });
            }
            ranges.push(start..nodes.len());
        }
        let mut graph = Self {
            files,
            nodes,
            ranges,
            names,
            partial,
        };
        resolve::link(&mut graph, cancel)?;
        for id in 0..graph.nodes.len() {
            let Some(def) = graph.definition(id) else {
                continue;
            };
            let node = &graph.nodes[id];
            let breadth = node
                .incoming
                .chunk_by(|a, b| graph.nodes[a.node].file == graph.nodes[b.node].file)
                .count();
            // Favor names used in several files over repeated local calls to helpers.
            let specificity = def.name.chars().count().min(12);
            graph.nodes[id].rank = breadth * specificity.pow(2);
        }
        Ok(graph)
    }

    pub fn definition(&self, id: Id) -> Option<&Definition> {
        let file = self.nodes[id].file;
        let index = id - self.ranges[file].start;
        self.files[file]
            .symbols
            .definitions
            .get(index.checked_sub(1)?)
    }

    pub fn file(&self, id: Id) -> &SourceFile {
        &self.files[self.nodes[id].file]
    }

    pub fn ids(&self, file: usize) -> Range<Id> {
        let range = &self.ranges[file];
        range.start + 1..range.end
    }

    pub fn name(&self, id: Id) -> String {
        self.definition(id)
            .map(Definition::qualified)
            .unwrap_or_else(|| "<module>".into())
    }

    pub fn location(&self, id: Id) -> String {
        format!(
            "{}:{}",
            self.file(id).path,
            self.definition(id).map_or(1, |d| d.line)
        )
    }

    pub fn describe(&self, id: Id) -> String {
        if let Some(def) = self.definition(id) {
            format!("{} {} {}", self.location(id), def.kind, def.qualified())
        } else {
            self.file(id).path.clone()
        }
    }

    pub fn is_test(&self, id: Id) -> bool {
        if self.definition(id).is_some_and(|def| def.test) {
            return true;
        }
        let path = &self.file(id).path;
        let name = path.rsplit('/').next().unwrap_or(path);
        path.split('/')
            .any(|part| matches!(part, "tests" | "test" | "__tests__" | "spec"))
            || name.contains(".test.")
            || name.contains(".spec.")
            || name.starts_with("test_")
            || name.contains("_test.")
            || name.contains("_tests.")
    }

    pub fn edge(&mut self, from: Id, to: Id, line: usize, relation: Relation, evidence: Evidence) {
        self.nodes[from].outgoing.push(Edge {
            node: to,
            line,
            relation,
            evidence,
        });
        self.nodes[to].incoming.push(Edge {
            node: from,
            line,
            relation,
            evidence,
        });
    }
}
