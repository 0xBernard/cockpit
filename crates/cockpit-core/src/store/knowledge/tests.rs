use super::*;
use crate::Mode;

#[test]
fn board_only_shows_its_own_tasks_and_tracks_interruption() {
    let db = CockpitDb::open_in_memory().unwrap();
    let chat = || {
        db.create_session(None, Mode::Chat, "test", None, None)
            .unwrap()
            .id
    };
    let driver = chat();
    let child = chat();
    let message = db
        .append_message(&child, "assistant", Some("p"), Some("m"), "", "[]")
        .unwrap();
    db.set_session_status(&child, "streaming").unwrap();
    db.track_consult(&driver, "Reviewer", "Check", &child, &message.id)
        .unwrap();
    assert_eq!(db.board(&driver).unwrap().cards[0].status, "running");
    assert!(db.board(&child).unwrap().cards.is_empty());
    db.recover_interrupted_sessions().unwrap();
    assert_eq!(db.board(&driver).unwrap().cards[0].status, "interrupted");
    db.delete_session(&child).unwrap();
    assert!(db.board(&driver).unwrap().cards.is_empty());
}

fn save(workspace: Option<&str>, title: &str, body: &str, pinned: bool) -> WikiEdit {
    WikiEdit::Save {
        id: None,
        revision: None,
        workspace_id: workspace.map(String::from),
        title: title.into(),
        body: body.into(),
        pinned,
    }
}

#[test]
fn persistence_project_boundaries_and_conflict_detection() {
    let dir = std::env::temp_dir().join(new_id());
    let f = dir.join("db.sqlite");
    let db = CockpitDb::open(&f).unwrap();
    let a = db.upsert_workspace("a", "/a", None, None).unwrap();
    let b = db.upsert_workspace("b", "/b", None, None).unwrap();
    let work = |w: &str| {
        db.create_session(Some(w), Mode::Work, "work", None, None)
            .unwrap()
            .id
    };
    let aa = work(&a.id);
    let ab = work(&a.id);
    let bb = work(&b.id);
    let chat = db
        .create_session(None, Mode::Chat, "chat", None, None)
        .unwrap()
        .id;
    let one = db
        .edit_wiki(&aa, save(Some(&a.id), "Build", "Project A private", true))
        .unwrap();
    let page = &one.pages[0];
    db.edit_wiki(&chat, save(None, "Preferences", "Harness wide", true))
        .unwrap();
    assert!(db
        .edit_wiki(&bb, save(Some(&a.id), "Foreign", "forbidden", true))
        .is_err());
    assert!(db
        .edit_wiki(
            &bb,
            WikiEdit::Delete {
                id: page.id.clone(),
                revision: 1
            }
        )
        .is_err());
    assert!(db
        .edit_wiki(
            &aa,
            WikiEdit::Delete {
                id: page.id.clone(),
                revision: 0
            }
        )
        .is_err());
    db.edit_wiki(
        &aa,
        WikiEdit::Settings {
            enabled: false,
            advisers: false,
        },
    )
    .unwrap();
    drop(db);
    let db = CockpitDb::open(&f).unwrap();
    for id in [&bb, &chat] {
        let w = db.wiki(id).unwrap();
        assert_eq!(w.pages.len(), 1);
        assert!(w.recall("hello", false).contains("Harness wide"));
    }
    assert!(db.wiki(&aa).unwrap().recall("hello", false).is_empty());
    let wiki = db.wiki(&ab).unwrap();
    assert!(wiki.recall("hello", true).contains("Project A private"));
    assert!(wiki.recall("hello", false).contains("Harness wide"));
    db.edit_wiki(
        &ab,
        WikiEdit::Delete {
            id: page.id.clone(),
            revision: 1,
        },
    )
    .unwrap();
    assert_eq!(db.wiki(&aa).unwrap().pages.len(), 1);
    drop(db);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn retrieval_prioritizes_links_and_bounds_unicode_excerpts() {
    let db = CockpitDb::open_in_memory().unwrap();
    let s = db
        .create_session(None, Mode::Chat, "chat", None, None)
        .unwrap()
        .id;
    let wiki = db
        .edit_wiki(&s, save(None, "UX", "Prefer high contrast", false))
        .unwrap();
    assert!(wiki.recall("unrelated", false).is_empty());
    assert!(wiki.recall("contrast", false).contains("Prefer high"));
    for i in 0..8 {
        db.edit_wiki(
            &s,
            save(None, &format!("Pinned {i}"), &"🌎".repeat(500), true),
        )
        .unwrap();
    }
    let context = db.wiki(&s).unwrap().recall("[[UX]]", true);
    assert!(context.contains("Prefer high"));
    assert!(context.len() < 3800);
}

#[test]
fn board_artifact_is_a_session_scoped_snapshot() {
    let db = CockpitDb::open_in_memory().unwrap();
    let chat = || {
        db.create_session(None, Mode::Chat, "test", None, None)
            .unwrap()
            .id
    };
    let id = chat();
    let other = chat();
    assert!(!db.acp_roles(&id).unwrap());
    db.edit_board(&id, BoardEdit::AcpRoles { enabled: true })
        .unwrap();
    assert!(!db.acp_roles(&other).unwrap());
    let b = db
        .edit_board(
            &id,
            BoardEdit::Note {
                prompt: "Original".into(),
            },
        )
        .unwrap();
    assert!(b.acp_roles);
    let card = b.cards[0].id.clone();
    let save = || BoardEdit::SaveArtifact {
        id: card.clone(),
        title: "Deliverable".into(),
    };
    assert!(db.edit_board(&other, save()).is_err());
    db.edit_board(&id, save()).unwrap();
    assert!(db.edit_board(&id, save()).is_err());
    db.edit_board(&id, BoardEdit::RemoveNote { id: card.clone() })
        .unwrap();
    assert_eq!(db.board_artifact(&id, &card).unwrap(), "Original");
    assert!(db.board_artifact(&other, &card).is_err());
    assert!(db.wiki(&id).unwrap().pages.is_empty());
    db.delete_session(&id).unwrap();
    assert!(db.board_artifact(&id, &card).is_err());
}
