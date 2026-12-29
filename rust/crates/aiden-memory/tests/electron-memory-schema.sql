-- The schema Electron runs each time it opens memory-v1.sqlite, copied unchanged from
-- main/services/memory-store.ts (openDatabase) at 949c8031c2 (v0.75.0). It moves the document index from the
-- triggers of v0.74 (memory_documents_ai, _ad) to a queue its indexer worker empties.
CREATE TABLE IF NOT EXISTS memory_facts (
  id TEXT PRIMARY KEY,
  scope_kind TEXT NOT NULL CHECK (scope_kind IN ('bot', 'workspace')),
  scope_id TEXT NOT NULL,
  normalized_text TEXT NOT NULL,
  provenance_kind TEXT NOT NULL CHECK (provenance_kind IN ('user_edit', 'chat_message')),
  source_id TEXT,
  source_chat_id TEXT,
  source_message_id TEXT,
  source_turn_id TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  confidence REAL NOT NULL CHECK (confidence >= 0 AND confidence <= 1),
  expires_at INTEGER,
  review_state TEXT NOT NULL CHECK (review_state = 'approved'),
  state TEXT NOT NULL CHECK (state IN ('active', 'superseded')),
  supersedes_id TEXT REFERENCES memory_facts(id),
  always_on INTEGER NOT NULL CHECK (always_on IN (0, 1)),
  archived_at INTEGER,
  last_used_at INTEGER,
  CHECK (
    (provenance_kind = 'user_edit' AND source_id IS NOT NULL AND source_chat_id IS NULL AND source_message_id IS NULL)
    OR
    (provenance_kind = 'chat_message' AND source_id IS NULL AND source_chat_id IS NOT NULL AND source_message_id IS NOT NULL)
  )
);
CREATE UNIQUE INDEX IF NOT EXISTS memory_active_text
  ON memory_facts(scope_kind, scope_id, normalized_text) WHERE state = 'active';
CREATE INDEX IF NOT EXISTS memory_scope_state
  ON memory_facts(scope_kind, scope_id, state, always_on, updated_at);
CREATE INDEX IF NOT EXISTS memory_facts_source_chat
  ON memory_facts(source_chat_id, provenance_kind);
CREATE INDEX IF NOT EXISTS memory_facts_supersedes
  ON memory_facts(supersedes_id);
CREATE VIRTUAL TABLE IF NOT EXISTS memory_facts_fts USING fts5(
  normalized_text,
  content='memory_facts',
  content_rowid='rowid',
  tokenize='unicode61 remove_diacritics 2'
);
CREATE TRIGGER IF NOT EXISTS memory_facts_ai AFTER INSERT ON memory_facts BEGIN
  INSERT INTO memory_facts_fts(rowid, normalized_text) VALUES (new.rowid, new.normalized_text);
END;
CREATE TRIGGER IF NOT EXISTS memory_facts_ad AFTER DELETE ON memory_facts BEGIN
  INSERT INTO memory_facts_fts(memory_facts_fts, rowid, normalized_text)
    VALUES ('delete', old.rowid, old.normalized_text);
END;
CREATE TRIGGER IF NOT EXISTS memory_facts_au AFTER UPDATE OF normalized_text ON memory_facts BEGIN
  INSERT INTO memory_facts_fts(memory_facts_fts, rowid, normalized_text)
    VALUES ('delete', old.rowid, old.normalized_text);
  INSERT INTO memory_facts_fts(rowid, normalized_text) VALUES (new.rowid, new.normalized_text);
END;
CREATE TABLE IF NOT EXISTS memory_documents (
  id TEXT PRIMARY KEY,
  scope_kind TEXT NOT NULL CHECK (scope_kind IN ('bot', 'workspace')),
  scope_id TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('transcript', 'artifact')),
  normalized_text TEXT NOT NULL,
  source_chat_id TEXT NOT NULL,
  source_id TEXT NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS memory_documents_scope
  ON memory_documents(scope_kind, scope_id, source_chat_id, updated_at);
CREATE INDEX IF NOT EXISTS memory_documents_source_chat
  ON memory_documents(source_chat_id);
CREATE VIRTUAL TABLE IF NOT EXISTS memory_documents_fts USING fts5(
  normalized_text,
  content='memory_documents',
  content_rowid='rowid',
  tokenize='unicode61 remove_diacritics 2'
);
DROP TRIGGER IF EXISTS memory_documents_ai;
DROP TRIGGER IF EXISTS memory_documents_ad;
CREATE TABLE IF NOT EXISTS memory_documents_fts_queue (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  op TEXT NOT NULL CHECK (op IN ('insert', 'delete')),
  doc_rowid INTEGER NOT NULL,
  normalized_text TEXT NOT NULL
);
CREATE TRIGGER IF NOT EXISTS memory_documents_fts_queue_ai AFTER INSERT ON memory_documents BEGIN
  INSERT INTO memory_documents_fts_queue (op, doc_rowid, normalized_text)
    VALUES ('insert', new.rowid, new.normalized_text);
END;
CREATE TRIGGER IF NOT EXISTS memory_documents_fts_queue_ad AFTER DELETE ON memory_documents BEGIN
  INSERT INTO memory_documents_fts_queue (op, doc_rowid, normalized_text)
    VALUES ('delete', old.rowid, old.normalized_text);
END;
CREATE TRIGGER IF NOT EXISTS memory_documents_fts_queue_au AFTER UPDATE OF normalized_text ON memory_documents BEGIN
  INSERT INTO memory_documents_fts_queue (op, doc_rowid, normalized_text)
    VALUES ('delete', old.rowid, old.normalized_text);
  INSERT INTO memory_documents_fts_queue (op, doc_rowid, normalized_text)
    VALUES ('insert', new.rowid, new.normalized_text);
END;
