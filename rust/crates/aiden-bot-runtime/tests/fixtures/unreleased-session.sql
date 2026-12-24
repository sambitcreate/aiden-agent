-- A session.sqlite as the unreleased Rust builds before Pi's own format wrote it: one answered turn, one cut off, a
-- steer waiting behind it, and a shared document.
CREATE TABLE conversations (id TEXT PRIMARY KEY, agent_json TEXT NOT NULL, created_at INTEGER NOT NULL);
CREATE TABLE entries (id INTEGER PRIMARY KEY AUTOINCREMENT, conversation_id TEXT NOT NULL, kind TEXT NOT NULL,
    head INTEGER, data_json TEXT, model_json TEXT NOT NULL, created_at INTEGER NOT NULL);
CREATE TABLE submissions (id INTEGER PRIMARY KEY AUTOINCREMENT, conversation_id TEXT NOT NULL, request_id TEXT,
    sub_type TEXT NOT NULL, status TEXT NOT NULL, content_json TEXT, entry_id INTEGER, when_busy TEXT,
    created_at INTEGER NOT NULL, entry_kind TEXT, entry_data_json TEXT, reason TEXT, detail TEXT, answer_id INTEGER,
    abort_requested INTEGER NOT NULL DEFAULT 0, tools_started INTEGER NOT NULL DEFAULT 0);
CREATE TABLE memos (task_id TEXT NOT NULL, name TEXT NOT NULL, value_json TEXT NOT NULL, PRIMARY KEY (task_id, name));
CREATE TABLE docs (conversation_id TEXT NOT NULL, key TEXT NOT NULL, value_json TEXT NOT NULL,
    PRIMARY KEY (conversation_id, key));
CREATE TABLE compaction_tasks (id INTEGER PRIMARY KEY AUTOINCREMENT, conversation_id TEXT NOT NULL,
    status TEXT NOT NULL, abort_requested INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL);
INSERT INTO conversations VALUES('root', '{"model":{"provider":"faux","modelId":"faux-1"}}', 1);
INSERT INTO entries VALUES(1, 'root', 'pi.user', NULL, NULL, '[{"role":"user","content":"hello","timestamp":1}]', 1);
INSERT INTO entries VALUES(2, 'root', 'pi.assistant', NULL, NULL, '[{"role":"assistant","content":[{"type":"text","text":"hi"}],"stopReason":"stop","timestamp":2}]', 2);
INSERT INTO entries VALUES(3, 'root', 'pi.user', NULL, NULL, '[{"role":"user","content":"second","timestamp":3}]', 3);
INSERT INTO submissions VALUES(1, 'root', 'a', 'input', 'done', '"hello"', 1, NULL, 1, NULL, NULL, NULL, NULL, 2, 0, 0);
INSERT INTO submissions VALUES(2, 'root', 'b', 'input', 'placed', '"second"', 3, NULL, 3, NULL, NULL, NULL, NULL, NULL, 0, 1);
INSERT INTO submissions VALUES(3, 'root', 'c', 'input', 'queued', '"later"', NULL, 'steer', 4, NULL, NULL, NULL, NULL, NULL, 0, 0);
INSERT INTO docs VALUES('root', 'aiden.resume-operations:root', '{"receipts":[{"id":"r-1"}]}');
INSERT INTO docs VALUES('root', 'aiden.bot-partial-answer', '{"role":"assistant","content":[]}');
