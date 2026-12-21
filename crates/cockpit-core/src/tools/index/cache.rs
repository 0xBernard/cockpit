//! Per-root snapshots and a disposable SQLite cache. Only file-local facts
//! survive a restart. Cross-file edges depend on the visible set and are
//! resolved again whenever any of those facts or permissions change.
use super::{
    check_cancel, graph::Graph, parse, Cancellation, SourceFile, MAX_BYTES, MAX_FILE, MAX_FILES,
    MAX_SYMBOLS,
};
use crate::permissions::is_protected_path;
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

pub(super) const MAX_ROOTS: usize = 4;
const VERIFY_INTERVAL: Duration = Duration::from_secs(60);
const VERSION: i64 = 1;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Stamp {
    pub(super) len: u64,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
    #[cfg(unix)]
    identity: (u64, i64, i64),
}

impl Stamp {
    fn new(m: &fs::Metadata) -> Self {
        Self {
            len: m.len(),
            modified: m.modified().ok(),
            created: m.created().ok(),
            #[cfg(unix)]
            identity: {
                use std::os::unix::fs::MetadataExt;
                (m.ino(), m.ctime(), m.ctime_nsec())
            },
        }
    }
}

pub(super) struct Snapshot {
    graph: Option<Arc<Graph>>,
    scan_partial: bool,
    verified: Instant,
    pub stats: Stats,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            graph: None,
            scan_partial: false,
            verified: Instant::now(),
            stats: Stats::default(),
        }
    }
}

#[derive(Clone, Copy, Default, Debug, serde::Serialize)]
pub struct Stats {
    pub files: usize,
    pub definitions: usize,
    pub references: usize,
    pub parsed: usize,
    pub reused: usize,
    pub partial: bool,
    pub elapsed_ms: u64,
}

#[derive(Default)]
pub(super) struct Cache {
    disk: Option<Mutex<Connection>>,
    roots: Mutex<VecDeque<(PathBuf, Arc<Mutex<Snapshot>>)>>,
}

impl Cache {
    pub fn open(dir: &Path) -> Self {
        Self {
            disk: open_cache(dir).ok().map(Mutex::new),
            ..Self::default()
        }
    }
    pub fn persistent(&self) -> bool {
        self.disk.is_some()
    }

    fn slot(&self, root: &Path) -> Arc<Mutex<Snapshot>> {
        let mut roots = self.roots.lock().unwrap();
        let entry = roots
            .iter()
            .position(|(path, _)| path == root)
            .and_then(|i| roots.remove(i))
            .unwrap_or_else(|| (root.to_owned(), Arc::default()));
        let slot = entry.1.clone();
        roots.push_front(entry);
        roots.truncate(MAX_ROOTS);
        slot
    }

    pub fn stats(&self, root: &Path) -> Option<Stats> {
        let root = root.canonicalize().ok()?;
        let slot = self
            .roots
            .lock()
            .ok()?
            .iter()
            .find(|(p, _)| p == &root)?
            .1
            .clone();
        let snapshot = slot.try_lock().ok()?;
        snapshot.graph.as_ref().map(|_| snapshot.stats)
    }

    pub fn graph(
        &self,
        root: &Path,
        path: &Path,
        protected: Vec<String>,
        cancel: &Cancellation,
    ) -> Result<Arc<Graph>, String> {
        check_cancel(cancel)?;
        let started = Instant::now();
        let slot = self.slot(root);
        let mut snapshot = slot.lock().map_err(|_| "index refresh interrupted")?;
        check_cancel(cancel)?;
        let verify = snapshot.verified.elapsed() >= VERIFY_INTERVAL;
        let previous = snapshot.graph.as_ref();
        let existing: HashMap<_, _> = previous
            .into_iter()
            .flat_map(|g| g.files.iter())
            .map(|f| (f.path.as_str(), f))
            .collect();
        let scoped = root != path;
        let prune = !scoped && protected.is_empty();
        let workspace = root.to_path_buf();
        let entries = super::super::filtered_files(root, path, move |entry| {
            if entry.depth() == 0 {
                return true;
            }
            let name = entry.file_name().to_string_lossy();
            if name.starts_with('.') || name.contains(char::is_control) {
                return false;
            }
            if entry.file_type().is_some_and(|ty| ty.is_dir()) {
                if matches!(
                    name.as_ref(),
                    "target" | "node_modules" | "dist" | "build" | "vendor" | "__pycache__"
                ) {
                    return false;
                }
            } else if entry
                .path()
                .extension()
                .and_then(|e| e.to_str())
                .and_then(parse::language)
                .is_none()
            {
                return false;
            }
            protected.is_empty()
                || !is_protected_path(entry.path(), Some(&workspace), None, &protected)
        })?;
        let mut files = Vec::new();
        let mut updates = Vec::new();
        let mut stats = Stats::default();
        let mut bytes = 0;
        let mut count = 0;
        let mut changed = previous.is_none();
        for entry in entries {
            check_cancel(cancel)?;
            if files.len() >= MAX_FILES || bytes >= MAX_BYTES || count >= MAX_SYMBOLS {
                stats.partial = true;
                break;
            }
            let Ok(file) = entry else {
                stats.partial = true;
                continue;
            };
            let Some(relative) = file.strip_prefix(root).ok().and_then(Path::to_str) else {
                stats.partial = true;
                continue;
            };
            let relative = relative.replace(std::path::MAIN_SEPARATOR, "/");
            let Some(ext) = file.extension().and_then(|e| e.to_str()) else {
                continue;
            };
            let Some((family, language)) = parse::language(ext) else {
                continue;
            };
            let Ok(metadata) = fs::symlink_metadata(&file) else {
                stats.partial = true;
                continue;
            };
            if !metadata.is_file() || metadata.len() > MAX_FILE {
                stats.partial = true;
                continue;
            }
            let stamp = Stamp::new(&metadata);
            bytes += stamp.len as usize;
            if bytes > MAX_BYTES {
                stats.partial = true;
                break;
            }
            let old = existing.get(relative.as_str()).copied();
            let same = old.filter(|old| !verify && stamp.modified.is_some() && old.stamp == stamp);
            let (hash, symbols) = if let Some(hit) = same {
                (hit.hash, hit.symbols.clone())
            } else {
                let mut data = Vec::new();
                if File::open(&file)
                    .and_then(|f| f.take(MAX_FILE + 1).read_to_end(&mut data))
                    .is_err()
                    || data.len() as u64 != stamp.len
                    || data.contains(&0)
                    || fs::symlink_metadata(&file)
                        .ok()
                        .map(|m| Stamp::new(&m))
                        .as_ref()
                        != Some(&stamp)
                {
                    stats.partial = true;
                    continue;
                }
                let Ok(source) = std::str::from_utf8(&data) else {
                    stats.partial = true;
                    continue;
                };
                let hash: [u8; 32] = Sha256::digest(&data).into();
                let cached = old
                    .filter(|f| f.hash == hash)
                    .map(|f| f.symbols.clone())
                    .or_else(|| self.load(root, &relative, &hash));
                let symbols = if let Some(hit) = cached {
                    hit
                } else {
                    let parsed = parse::parse(&language, ext == "svelte", source, cancel)?;
                    if count + parsed.len() > MAX_SYMBOLS {
                        stats.partial = true;
                        break;
                    }
                    stats.parsed += 1;
                    updates.push(files.len());
                    Arc::new(parsed)
                };
                (hash, symbols)
            };
            count += symbols.len();
            if count > MAX_SYMBOLS {
                stats.partial = true;
                break;
            }
            stats.definitions += symbols.definitions.len();
            stats.references += symbols.references.len() + symbols.imports.len();
            changed |= previous
                .and_then(|g| g.files.get(files.len()))
                .is_none_or(|p| p.path != relative || p.hash != hash || p.stamp != stamp);
            files.push(SourceFile {
                path: relative,
                stamp,
                hash,
                family,
                symbols,
            });
        }
        check_cancel(cancel)?;
        stats.files = files.len();
        stats.reused = stats.files - stats.parsed;
        changed |= previous.is_some_and(|g| g.files.len() != files.len())
            || snapshot.scan_partial != stats.partial;
        let graph = if changed {
            let graph = Arc::new(Graph::build(files, stats.partial, cancel)?);
            check_cancel(cancel)?;
            // A restricted or scoped scan has no authority to evict other files.
            if let (Some(disk), Some(key)) = (&self.disk, root.to_str()) {
                let _ = save(
                    &mut disk.lock().unwrap(),
                    key,
                    &graph.files,
                    &updates,
                    prune && !stats.partial,
                );
            }
            graph
        } else {
            previous.unwrap().clone()
        };
        // A subtree is a view. Do not evict the full graph, replace the
        // workspace statistics or reset the verification deadline for siblings.
        if !scoped {
            if verify || previous.is_none() {
                snapshot.verified = Instant::now();
            }
            snapshot.scan_partial = stats.partial;
            stats.partial = graph.partial;
            stats.elapsed_ms = started.elapsed().as_millis() as u64;
            snapshot.stats = stats;
            snapshot.graph = Some(graph.clone());
        }
        Ok(graph)
    }

    fn load(&self, root: &Path, path: &str, hash: &[u8; 32]) -> Option<Arc<parse::Symbols>> {
        let db = self.disk.as_ref()?;
        let data: Vec<u8> = db
            .lock()
            .ok()?
            .prepare_cached("SELECT facts FROM files WHERE root=?1 AND path=?2 AND digest=?3")
            .ok()?
            .query_row(params![root.to_str()?, path, hash], |r| r.get(0))
            .optional()
            .ok()??;
        let symbols: parse::Symbols = serde_json::from_slice(&data).ok()?;
        if symbols.len() > MAX_SYMBOLS
            || symbols
                .references
                .iter()
                .any(|r| r.caller.is_some_and(|c| c >= symbols.definitions.len()))
        {
            return None;
        }
        Some(Arc::new(symbols))
    }
}

fn open_cache(dir: &Path) -> rusqlite::Result<Connection> {
    let mut db = Connection::open(dir.join("code-index.sqlite3"))?;
    db.busy_timeout(Duration::from_millis(250))?;
    db.pragma_update(None, "journal_mode", "WAL")?;
    let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if version != VERSION {
        let tx = db.transaction()?;
        tx.execute_batch(
            "DROP TABLE IF EXISTS files;
            CREATE TABLE files(root TEXT NOT NULL, path TEXT NOT NULL, digest BLOB NOT NULL,
                facts BLOB NOT NULL, PRIMARY KEY(root,path)) WITHOUT ROWID;
            DROP TABLE IF EXISTS roots;
            CREATE TABLE roots(root TEXT PRIMARY KEY, used INTEGER NOT NULL);",
        )?;
        tx.pragma_update(None, "user_version", VERSION)?;
        tx.commit()?;
    }
    Ok(db)
}

fn save(
    db: &mut Connection,
    root: &str,
    files: &[SourceFile],
    updates: &[usize],
    prune: bool,
) -> rusqlite::Result<()> {
    let tx = db.transaction()?;
    tx.execute(
        "INSERT OR REPLACE INTO roots(root,used) VALUES (?1,unixepoch())",
        [root],
    )?;
    if prune {
        let paths: HashSet<_> = files.iter().map(|f| f.path.as_str()).collect();
        let mut all = tx.prepare("SELECT path FROM files WHERE root=?1")?;
        let old = all
            .query_map([root], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for path in old {
            if !paths.contains(path.as_str()) {
                tx.execute(
                    "DELETE FROM files WHERE root=?1 AND path=?2",
                    params![root, path],
                )?;
            }
        }
    }
    {
        let mut write = tx
            .prepare("INSERT OR REPLACE INTO files(root,path,digest,facts) VALUES (?1,?2,?3,?4)")?;
        for &i in updates {
            let f = &files[i];
            let facts = serde_json::to_vec(f.symbols.as_ref())
                .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
            write.execute(params![root, f.path, f.hash, facts])?;
        }
    }
    // Bound persistent retention even with a stream of disposable worktrees.
    tx.execute(
        "DELETE FROM roots WHERE root IN (
            SELECT root FROM roots ORDER BY used DESC,rowid DESC LIMIT -1 OFFSET 16
        )",
        [],
    )?;
    tx.execute(
        "DELETE FROM files WHERE root NOT IN (SELECT root FROM roots)",
        [],
    )?;
    tx.commit()
}
