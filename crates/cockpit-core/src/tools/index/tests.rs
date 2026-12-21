use super::super::{execute, tests::TempDir};
use serde_json::json;
use std::{fs, path::Path};

async fn run(root: &Path, args: serde_json::Value) -> String {
    let result = execute("CodeIndex", &args, root).await;
    assert!(!result.is_error, "{}", result.output);
    result.output
}

#[tokio::test]
async fn ranks_definitions_and_traces_calls_with_correct_scope() {
    let dir = TempDir::new();
    let root = dir.path();
    fs::write(
        root.join("a.rs"),
        "fn helper() {}\nfn handle() { helper(); }\nfn handler() {}",
    )
    .unwrap();
    fs::write(root.join("b.rs"), "fn driver() {\n  fn inner() { crate::a::handle(); }\n  handle();\n  // handle();\n  let text = \"handle()\";\n}").unwrap();
    fs::write(root.join("other.py"), "def other():\n    handle()\n").unwrap();

    let map = run(root, json!({"limit":1})).await;
    assert_eq!(
        map.lines().nth(1),
        Some("a.rs:2 fn handle (2 refs)"),
        "{map}"
    );
    let focus = run(root, json!({"query":"HANDLE", "limit":1})).await;
    assert!(focus.contains("a.rs:2 fn handle (2 refs)"), "{focus}");
    assert!(
        focus.contains("<- driver::inner b.rs:2 (call, qualified)"),
        "{focus}"
    );
    assert!(focus.contains("<- driver b.rs:3"), "{focus}");
    assert!(focus.contains("-> helper a.rs:1"), "{focus}");
    assert!(!focus.contains("handler"));
    assert!(run(root, json!({"query":"b.rs"}))
        .await
        .contains("fn driver"));
}

#[tokio::test]
async fn connects_type_uses_and_marks_ambiguous_targets() {
    let dir = TempDir::new();
    let root = dir.path();
    fs::write(root.join("model.rs"), "pub struct User;\nfn save() {}").unwrap();
    fs::write(
        root.join("api.rs"),
        "fn submit(user: User) { save(); }\nfn save() {}",
    )
    .unwrap();
    let out = run(root, json!({"query":"User"})).await;
    assert!(out.contains("struct User (1 refs)"), "{out}");
    assert!(out.contains("<- submit api.rs:1 (type, inferred)"), "{out}");
    let out = run(root, json!({"query":"submit"})).await;
    assert!(out.contains("-> User model.rs:1 (type, inferred)"), "{out}");
    assert!(out.contains("-> save api.rs:2 (call, local)"), "{out}");
    let choices = run(root, json!({"operation":"callers","query":"save"})).await;
    assert!(
        choices.contains("Ambiguous")
            && choices.contains("model.rs:2")
            && choices.contains("api.rs:2"),
        "{choices}"
    );
}

#[tokio::test]
async fn parses_supported_grammars_and_preserves_svelte_lines() {
    let dir = TempDir::new();
    let root = dir.path();
    for (file, source, expected) in [
        ("lib.go", "package lib\nfunc Serve() {}", "lib.go:2 fn Serve"),
        ("job.py", "class Job:\n    def work(self): pass", "job.py:2 fn Job::work"),
        ("lib.js", "export function render() {}", "lib.js:1 fn render"),
        ("main.jsx", "const Page = () => <div/>;", "main.jsx:1 fn Page"),
        ("view.tsx", "function App() { return <Page/>; }", "view.tsx:1 fn App"),
        ("lib.ts", "export interface Action {}", "lib.ts:1 interface Action"),
        ("Tag.svelte", "<script module>function start() {}</script>\n<script lang=\"ts\">\nconst click = () => render();\n</script>\n<p>function fake() {}</p>", "Tag.svelte:3 fn click"),
    ] {
        fs::write(root.join(file), source).unwrap();
        let out = run(root, json!({"path":file})).await;
        assert!(out.contains(expected), "{out}");
        assert!(!out.contains("fake"));
    }
    let calls = run(root, json!({"query":"render"})).await;
    assert!(calls.contains("<- click Tag.svelte:3"), "{calls}");
}

#[tokio::test]
async fn refreshes_same_length_edits_and_obeys_current_scope_and_ignores() {
    let dir = TempDir::new();
    let root = dir.path();
    for sub in ["src", "target", "node_modules", ".git"] {
        fs::create_dir(root.join(sub)).unwrap();
        fs::write(root.join(sub).join("lib.rs"), "fn old() {}").unwrap();
    }
    fs::write(root.join("src/binary.rs"), "fn binary() {}\0").unwrap();
    fs::write(root.join("src/big.rs"), "fn large() {}".repeat(50_000)).unwrap();
    fs::write(root.join("test.rs"), "fn test() {}").unwrap();
    let first = run(root, json!({})).await;
    assert!(first.contains("2 matching definitions"), "{first}");
    assert!(first.contains("Partial index"));
    assert!(first.contains("src/lib.rs:1 fn old"));
    fs::write(root.join("src/lib.rs"), "fn new() {}").unwrap();
    let next = run(root, json!({"path":"src"})).await;
    assert!(next.contains("fn new"), "{next}");
    assert!(!next.contains("fn old") && !next.contains("fn test"));
    fs::write(root.join(".gitignore"), "src/lib.rs\n").unwrap();
    fs::remove_file(root.join("test.rs")).unwrap();
    assert!(run(root, json!({}))
        .await
        .contains("0 matching definitions"));
}

#[tokio::test]
async fn limits_large_results_and_rejects_invalid_arguments() {
    let dir = TempDir::new();
    let root = dir.path();
    let source = (0..80)
        .map(|i| format!("fn action_{i}() {{ nested(); }}\n"))
        .collect::<String>();
    fs::write(root.join("lib.rs"), source).unwrap();
    let out = run(root, json!({"limit":100})).await;
    assert_eq!(out.matches("fn action_").count(), 50);
    for args in [
        json!({"query":[]}),
        json!({"limit":0}),
        json!({"path":false}),
    ] {
        assert!(execute("CodeIndex", &args, root).await.is_error);
    }
}

#[tokio::test]
async fn resolves_named_aliases_types_and_dynamic_receivers_conservatively() {
    let dir = TempDir::new();
    let root = dir.path();
    fs::write(
        root.join("ops.rs"),
        "pub fn store() {}\npub struct Queue;\nimpl Queue { pub fn push(&self) {} }",
    )
    .unwrap();
    fs::write(root.join("entry.rs"),"use crate::ops::{store as persist, Queue};\nfn save(q: &Queue) { persist(); q.push(); other.push(); }\nfn push() {}").unwrap();
    fs::write(root.join("other.rs"), "fn store() {}").unwrap();
    let out = run(root, json!({"operation":"callees","query":"save"})).await;
    assert!(
        out.contains("ops.rs:1 fn store") && out.contains("ops.rs:3 fn Queue::push"),
        "{out}"
    );
    assert!(
        !out.contains("other.rs") && !out.contains("entry.rs:3"),
        "{out}"
    );
    let out = run(root, json!({"operation":"callers","query":"Queue::push"})).await;
    assert_eq!(out.matches("fn save").count(), 1, "{out}");
    let out = run(root, json!({"operation":"callers","query":"entry.rs:3"})).await;
    assert!(out.contains("No indexed matches"), "{out}");
    let out = run(root, json!({"operation":"importers","query":"ops.rs"})).await;
    assert!(
        out.contains("entry.rs") && !out.contains("other.rs"),
        "{out}"
    );
}

#[tokio::test]
async fn follows_imports_across_languages_and_never_links_an_unresolved_import() {
    let dir = TempDir::new();
    let root = dir.path();
    fs::create_dir(root.join("pkg")).unwrap();
    for (path,source) in [
        ("pkg/lib.ts","export function store() {}\nexport default function flush() {}"),
        ("app.ts","import flush, {store as save} from './pkg/lib.js';\nexport const post = () => { save(); flush(); };"),
        ("test.ts","import * as db from './pkg/lib';\nfunction verify() { db.store(); }"),
        ("external.ts","import {store} from 'not-local'; function external() { store(); }"),
        ("pkg/lib.py","def store(): pass"),
        ("pkg/app.py","from .lib import store as save\ndef submit(): save()"),
        ("pkg/db.go","package pkg\nfunc Store() {}"),
        ("server.go","package main\nimport db \"example.local/project/pkg\"\nfunc Serve() { db.Store() }"),
    ] {fs::write(root.join(path),source).unwrap();}
    for (query, target) in [
        ("post", "pkg/lib.ts:1"),
        ("verify", "pkg/lib.ts:1"),
        ("submit", "pkg/lib.py:1"),
        ("Serve", "pkg/db.go:2"),
    ] {
        let out = run(root, json!({"operation":"callees","query":query})).await;
        assert!(out.contains(target) && out.contains(", import]"), "{out}");
        if query == "post" {
            assert!(out.contains("fn flush"), "{out}");
        }
    }
    let out = run(root, json!({"operation":"callers","query":"pkg/lib.ts:1"})).await;
    assert!(
        out.contains("post") && out.contains("verify") && !out.contains("external"),
        "{out}"
    );
}

#[tokio::test]
async fn bounded_transitive_queries_find_tests_and_shortest_call_chains_through_cycles() {
    let dir = TempDir::new();
    let root = dir.path();
    fs::write(root.join("lib.rs"),"fn leaf() {}\nfn middle() { leaf(); entry(); }\nfn entry() { middle(); }\n#[test]\nfn writes_record() { entry(); }").unwrap();
    let out = run(
        root,
        json!({"operation":"path","query":"entry","to":"leaf"}),
    )
    .await;
    assert_eq!(out.lines().count(), 3, "{out}");
    assert!(out.contains("middle") && out.contains("leaf"), "{out}");
    let short = run(
        root,
        json!({"operation":"path","query":"entry","to":"leaf","depth":1}),
    )
    .await;
    assert!(short.contains("No indexed call path"), "{short}");
    let reverse = run(
        root,
        json!({"operation":"path","query":"leaf","to":"entry"}),
    )
    .await;
    assert!(reverse.contains("No indexed call path"));
    let tests = run(root, json!({"operation":"tests","query":"leaf"})).await;
    assert!(
        tests.contains("3 lib.rs:5 fn writes_record") && !tests.contains("fn middle"),
        "{tests}"
    );
    let impact = run(root, json!({"operation":"impact","query":"leaf","depth":2})).await;
    assert!(
        impact.contains("middle") && impact.contains("entry") && !impact.contains("writes_record"),
        "{impact}"
    );
    let outline = run(root, json!({"operation":"outline","path":"lib.rs"})).await;
    assert_eq!(outline.lines().count(), 4);
    assert!(
        outline.starts_with("lib.rs:1 fn leaf\nlib.rs:2 fn middle"),
        "{outline}"
    );
    for args in [
        json!({"operation":"missing"}),
        json!({"operation":"callers"}),
        json!({"operation":"path","query":"entry"}),
        json!({"token_budget":0}),
    ] {
        assert!(execute("CodeIndex", &args, root).await.is_error);
    }
}

#[test]
fn disk_reuse_refresh_delete_and_worktree_isolation() {
    use super::CodeIndex;
    let storage = TempDir::new();
    let a = TempDir::new();
    let b = TempDir::new();
    let root = a.path().canonicalize().unwrap();
    let other = b.path().canonicalize().unwrap();
    fs::write(
        root.join("lib.rs"),
        "fn save() { send(); }\n// private source prose",
    )
    .unwrap();
    fs::write(root.join("api.rs"), "fn send() {}").unwrap();
    fs::write(other.join("lib.rs"), "fn elsewhere() {}").unwrap();
    let (tx, _rx) = tokio::sync::oneshot::channel();
    let query =
        |idx: &CodeIndex, root: &Path| idx.query(&json!({}), root, root, vec![], &tx).unwrap();
    let open = || CodeIndex::new(Some(storage.path()), Default::default());
    {
        let idx = open();
        assert!(idx.persistent());
        assert!(query(&idx, &root).contains("fn save"));
        assert_eq!(idx.stats(&root).unwrap().parsed, 2);
        assert!(query(&idx, &other).contains("elsewhere"));
        assert!(!query(&idx, &root).contains("elsewhere"));
    }
    let idx = open();
    assert!(query(&idx, &root).contains("fn send (1 refs)"));
    let stats = idx.stats(&root).unwrap();
    assert_eq!((stats.reused, stats.parsed), (2, 0));
    let restricted = idx
        .query(
            &json!({"operation":"impact","query":"send"}),
            &root,
            &root,
            vec!["lib.rs".into()],
            &tx,
        )
        .unwrap();
    assert!(
        !restricted.contains("save") && !restricted.contains("lib.rs"),
        "{restricted}"
    );
    fs::write(root.join("api.rs"), "fn next() {}").unwrap();
    assert!(query(&idx, &root).contains("fn next"));
    assert_eq!(idx.stats(&root).unwrap().parsed, 1);
    fs::remove_file(root.join("lib.rs")).unwrap();
    assert!(!query(&idx, &root).contains("save"));
    let db = rusqlite::Connection::open(storage.path().join("code-index.sqlite3")).unwrap();
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM files WHERE root=?1",
            [root.to_str().unwrap()],
            |r| r.get::<_, usize>(0)
        )
        .unwrap(),
        1
    );
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
}

#[tokio::test]
async fn graph_budget_limits_rows_and_never_uses_invisible_files_as_bridges() {
    let dir = TempDir::new();
    let root = dir.path().canonicalize().unwrap();
    fs::write(
        root.join("main.py"),
        "def entry(): bridge()\ndef finish(): pass",
    )
    .unwrap();
    fs::write(root.join("internal.py"), "def bridge(): finish()").unwrap();
    let index = super::CodeIndex::default();
    let (cancel, _rx) = tokio::sync::oneshot::channel();
    let args = json!({"operation":"path","query":"entry","to":"finish"});
    assert!(index
        .query(&args, &root, &root, vec![], &cancel)
        .unwrap()
        .contains("bridge"));
    let denied = index
        .query(&args, &root, &root, vec!["internal.py".into()], &cancel)
        .unwrap();
    assert!(
        denied.contains("No indexed call path") && !denied.contains("bridge"),
        "{denied}"
    );
    let long = (0..60)
        .map(|i| format!("def some_test_function_{i}(): entry()\n"))
        .collect::<String>();
    fs::write(root.join("long.py"), long).unwrap();
    let out = run(
        &root,
        json!({"operation":"callers","query":"entry","token_budget":128,"limit":50}),
    )
    .await;
    assert!(out.len() <= 512 && out.contains("omitted"), "{out}");
}

#[tokio::test]
async fn a_bounded_search_preserves_the_symbol_and_the_full_workspace_snapshot() {
    let dir = TempDir::new();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("entry.py"), "def entry(): pass").unwrap();
    let long = (0..10)
        .map(|i| format!("def passer_{i}_{}(): entry()\n", "é".repeat(52)))
        .collect::<String>();
    fs::write(root.join("users.py"), long).unwrap();
    let index = super::CodeIndex::default();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let args = json!({"query":"entry", "token_budget":128});
    let full = index.query(&args, &root, &root, vec![], &tx).unwrap();
    assert!(
        full.len() <= 512 && full.contains("entry.py:1 fn entry") && full.contains("omitted"),
        "{full}"
    );
    let view = index
        .query(&args, &root, &root.join("entry.py"), vec![], &tx)
        .unwrap();
    assert!(
        !view.contains("passer") && !view.contains("users.py"),
        "{view}"
    );
    assert_eq!(index.stats(&root).unwrap().files, 2);
    assert_eq!(index.query(&args, &root, &root, vec![], &tx).unwrap(), full);
    assert_eq!(index.stats(&root).unwrap().reused, 2);
    drop(rx);
    assert!(index.query(&args, &root, &root, vec![], &tx).is_err());
}

#[test]
fn disk_facts_omit_urls_literals_comments_and_ignored_sources() {
    let dir = TempDir::new();
    let root = dir.path().canonicalize().unwrap();
    let storage = TempDir::new();
    fs::write(
        root.join("lib.ts"),
        r#"
        import { run } from 'https://example.invalid/mod.ts?token=hidden_url';
        export function submit() {
            log('hidden_literal').flush();
            run();
            // hidden_comment
        }
        class C { ["hidden_property"]() {} }
    "#,
    )
    .unwrap();
    fs::write(root.join("other.ts"), "export function run() {}").unwrap();
    fs::write(root.join("omit.ts"), "export function hidden_file() {}").unwrap();
    fs::write(root.join(".gitignore"), "omit.ts\n").unwrap();
    let index = super::CodeIndex::new(Some(storage.path()), Default::default());
    let (tx, _rx) = tokio::sync::oneshot::channel();
    let result = index
        .query(
            &json!({"operation":"callers","query":"run"}),
            &root,
            &root,
            vec![],
            &tx,
        )
        .unwrap();
    assert!(result.contains("No indexed matches"), "{result}");
    let db = rusqlite::Connection::open(storage.path().join("code-index.sqlite3")).unwrap();
    let facts: String = db
        .query_row(
            "SELECT group_concat(CAST(facts AS TEXT)) FROM files",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        facts.contains("submit")
            && !facts.contains("hidden_")
            && !facts.contains("example.invalid"),
        "{facts}"
    );

    let git = root.join(".git");
    fs::create_dir(&git).unwrap();
    fs::write(git.join("hooks.py"), "def hidden_hook(): pass").unwrap();
    assert!(index.query(&json!({}), &git, &git, vec![], &tx).is_err());
}

#[tokio::test]
async fn active_workspace_refreshes_with_policy_and_stops_on_shutdown() {
    use std::time::{Duration, Instant};
    let dir = TempDir::new();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("src.rs"), "fn first() {}").unwrap();
    fs::write(root.join("private.rs"), "fn private() {}").unwrap();
    let index = super::CodeIndex::default();
    let (stop, shutdown) = tokio::sync::watch::channel(false);
    let job = tokio::spawn(index.clone().run_background(shutdown));
    let mut policy = crate::PermissionProfile::read_only();
    policy.protected_paths = vec!["private.rs".into()];
    index.activate(root.clone(), &policy);
    let wait_for = |defs| {
        let root = root.clone();
        let index = index.clone();
        tokio::time::timeout(Duration::from_secs(5), async move {
            loop {
                if index
                    .stats(&root)
                    .is_some_and(|s| s.files == 1 && s.definitions == defs)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
    };
    wait_for(1).await.unwrap();
    fs::write(root.join("src.rs"), "fn first() {}\nfn second() {}").unwrap();
    index
        .service
        .active
        .lock()
        .unwrap()
        .front_mut()
        .unwrap()
        .due = Instant::now();
    index.service.notify.notify_one();
    wait_for(2).await.unwrap();
    policy.workspace_read = crate::PolicyAction::Deny;
    index.activate(root, &policy);
    assert!(index.service.active.lock().unwrap().is_empty());
    stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), job)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn traces_cross_file_impact_and_test_callbacks_without_including_test_bodies() {
    let dir = TempDir::new();
    let root = dir.path();
    for (path, source) in [
        ("lib.ts", "export function store() {}"),
        (
            "api.ts",
            "import {store as persist} from './lib';\nexport function submit() { persist(); }",
        ),
        (
            "api.test.ts",
            "import {submit} from './api';\ntest('secret test label', () => { submit(); });",
        ),
        ("other.test.ts", "test('unrelated', () => {});"),
    ] {
        fs::write(root.join(path), source).unwrap();
    }
    let tests = run(root, json!({"operation":"tests","query":"store"})).await;
    assert!(
        tests.contains("api.test.ts:2 test test@2")
            && !tests.contains("secret")
            && !tests.contains("other.test.ts"),
        "{tests}"
    );
    let impacted = run(root, json!({"operation":"impact","query":"lib.ts"})).await;
    assert!(
        impacted.contains("api.ts")
            && impacted.contains("api.test.ts")
            && !impacted.contains("other.test.ts"),
        "{impacted}"
    );
    let importers = run(root, json!({"operation":"importers","query":"lib.ts"})).await;
    assert!(
        importers.contains("api.ts") && !importers.contains("api.test.ts"),
        "{importers}"
    );
}

#[tokio::test]
async fn follows_local_reexports_and_stops_at_cycles_and_excluded_files() {
    let dir = TempDir::new();
    let root = dir.path();
    fs::create_dir_all(root.join("ui/src/lib")).unwrap();
    fs::create_dir_all(root.join("pkg")).unwrap();
    for (path, source) in [
        ("ui/src/lib/ops.ts", "export function save() {}\nexport class Store { post() {} }"),
        ("ui/src/lib/tools.ts", "export { save as persist, Store } from './ops.js';"),
        ("ui/src/lib/index.ts", "export * from './tools';"),
        ("ui/src/app.ts", "import {persist as write, Store} from '$lib/index.js';\nfunction send(s: Store) { write(); s.post(); }"),
        ("ui/src/cycle.ts", "export {loop} from './other';"),
        ("ui/src/other.ts", "export {loop} from './cycle';"),
        ("ui/src/caller.ts", "import {loop} from '@/cycle'; function bad() {loop();}"),
        ("ui/src/unrelated.ts", "export function loop() {}"),
        ("ops.rs", "pub fn validate() {}"),
        ("facade.rs", "pub use crate::ops::validate as check;"),
        ("driver.rs", "use crate::facade::check;\nfn run() { check(); }"),
        ("pkg/__init__.py", "from .ops import flush as clear"),
        ("pkg/ops.py", "def flush(): pass"),
        ("main.py", "from pkg import clear\ndef reset(): clear()"),
    ] {
        fs::write(root.join(path), source).unwrap();
    }
    let inspect = |name| run(root, json!({"operation":"callees","query":name}));
    let web = inspect("send").await;
    assert!(
        web.contains("ops.ts:1 fn save") && web.contains("Store::post"),
        "{web}"
    );
    let rust = inspect("run").await;
    assert!(rust.contains("ops.rs:1 fn validate"), "{rust}");
    let python = inspect("reset").await;
    assert!(python.contains("pkg/ops.py:1 fn flush"), "{python}");
    let cycle = inspect("bad").await;
    assert!(cycle.contains("No indexed matches"), "{cycle}");
    fs::write(root.join(".gitignore"), "ui/src/lib/tools.ts\n").unwrap();
    let omitted = inspect("send").await;
    assert!(!omitted.contains("ops.ts"), "{omitted}");
}
