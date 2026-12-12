CREATE TABLE wiki_pages (
 id TEXT PRIMARY KEY,
 workspace_id TEXT REFERENCES workspaces(id) ON DELETE CASCADE,
 title TEXT NOT NULL COLLATE NOCASE,
 body TEXT NOT NULL,
 pinned INTEGER NOT NULL,
 updated_at TEXT NOT NULL,
 revision INTEGER NOT NULL DEFAULT 1
);
CREATE UNIQUE INDEX wiki_title ON wiki_pages(ifnull(workspace_id,''),title);
CREATE TABLE recall_settings (
 session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
 enabled INTEGER NOT NULL,
 advisers INTEGER NOT NULL
);
CREATE TABLE board_roles (
 driver_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
 name TEXT NOT NULL,
 provider TEXT NOT NULL,
 model TEXT NOT NULL,
 instructions TEXT NOT NULL,
 PRIMARY KEY(driver_id,name)
);
CREATE TABLE board_cards (
 id TEXT PRIMARY KEY,
 driver_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
 prompt TEXT NOT NULL,
 agent TEXT,
 session_id TEXT REFERENCES sessions(id) ON DELETE CASCADE,
 message_id TEXT UNIQUE REFERENCES messages(id) ON DELETE CASCADE,
 created_at TEXT NOT NULL
);
CREATE INDEX board_driver ON board_cards(driver_id,id DESC);
CREATE INDEX board_child ON board_cards(session_id);
