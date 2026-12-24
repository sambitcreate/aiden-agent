-- Dumped from the session.sqlite Pi Durable 1.8.0 (schema 3) left when its process ended while an answer was being
-- written: `node pi-durable.mjs <node_modules> <session.sqlite> hi answer`. Every change to `pi.live` since the turn
-- began is a delta.
PRAGMA foreign_keys=OFF;
BEGIN TRANSACTION;
CREATE TABLE durable_schema (
			singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
			version INTEGER NOT NULL CHECK (version >= 0)
		) STRICT;
INSERT INTO durable_schema VALUES(1,3);
CREATE TABLE durable_metadata (
			singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
			next_id TEXT NOT NULL,
			next_seq INTEGER NOT NULL
		) STRICT;
INSERT INTO durable_metadata VALUES(1,'11',15);
CREATE TABLE record_ids (
			id INTEGER PRIMARY KEY,
			record_type TEXT NOT NULL CHECK (record_type IN ('conversation', 'entry', 'task', 'submission', 'document'))
		) STRICT;
INSERT INTO record_ids VALUES(1,'conversation');
INSERT INTO record_ids VALUES(2,'document');
INSERT INTO record_ids VALUES(3,'document');
INSERT INTO record_ids VALUES(4,'document');
INSERT INTO record_ids VALUES(5,'document');
INSERT INTO record_ids VALUES(6,'document');
INSERT INTO record_ids VALUES(7,'entry');
INSERT INTO record_ids VALUES(8,'submission');
INSERT INTO record_ids VALUES(9,'task');
INSERT INTO record_ids VALUES(10,'entry');
CREATE TABLE conversations (
			id INTEGER PRIMARY KEY,
			owner_conversation_id INTEGER,
			owner_task_id INTEGER,
			record TEXT NOT NULL CHECK (json_valid(record))
		) STRICT;
INSERT INTO conversations VALUES(1,NULL,NULL,'{"id":1}');
CREATE TABLE entries (
			id INTEGER PRIMARY KEY,
			conversation_id INTEGER NOT NULL,
			head INTEGER,
			commit_seq INTEGER NOT NULL,
			record TEXT NOT NULL CHECK (json_valid(record))
		) STRICT;
INSERT INTO entries VALUES(7,1,NULL,2,'{"model":[{"role":"user","content":"hi","timestamp":1798006641222}],"kind":"pi.user","id":7,"conversationId":1}');
INSERT INTO entries VALUES(10,1,NULL,4,'{"model":[{"role":"system","content":"","toolsAdded":[{"name":"send_mail","description":"Send","parameters":{"type":"object","properties":{"to":{"type":"string"}}}}],"timestamp":1798006641235}],"kind":"pi.system","id":10,"conversationId":1,"byTaskId":9}');
CREATE TABLE submissions (
			id INTEGER PRIMARY KEY,
			conversation_id INTEGER NOT NULL,
			request_id TEXT,
			status TEXT NOT NULL CHECK (status IN ('queued', 'placed', 'done', 'unanswered')),
			record TEXT NOT NULL CHECK (json_valid(record))
		) STRICT;
INSERT INTO submissions VALUES(8,1,'pi-hi','placed','{"conversationId":1,"requestId":"pi-hi","type":"input","status":"placed","entry":7,"id":8}');
CREATE TABLE documents (
			id INTEGER PRIMARY KEY,
			kind TEXT NOT NULL,
			family INTEGER NOT NULL CHECK (family IN (0, 1)),
			key_value TEXT NOT NULL,
			scope_kind TEXT NOT NULL CHECK (scope_kind IN ('session', 'conversation', 'task')),
			owner_id INTEGER NOT NULL,
			created_at INTEGER NOT NULL,
			retired_at INTEGER,
			record TEXT NOT NULL CHECK (json_valid(record))
		) STRICT;
INSERT INTO documents VALUES(2,'pi.live',0,'','conversation',1,1,NULL,'{"id":2,"kind":"pi.live","scope":{"kind":"conversation","conversationId":1},"history":"latest","fork":"initial","createdAt":1}');
INSERT INTO documents VALUES(3,'pi.inbox',0,'','conversation',1,1,NULL,'{"id":3,"kind":"pi.inbox","scope":{"kind":"conversation","conversationId":1},"history":"latest","fork":"initial","createdAt":1}');
INSERT INTO documents VALUES(4,'pi.usage',0,'','conversation',1,1,NULL,'{"id":4,"kind":"pi.usage","scope":{"kind":"conversation","conversationId":1},"history":"latest","fork":"initial","createdAt":1}');
INSERT INTO documents VALUES(5,'pi.provider',0,'','conversation',1,1,NULL,'{"id":5,"kind":"pi.provider","scope":{"kind":"conversation","conversationId":1},"history":"latest","fork":"initial","createdAt":1}');
INSERT INTO documents VALUES(6,'pi.agent',0,'','conversation',1,1,NULL,'{"id":6,"kind":"pi.agent","scope":{"kind":"conversation","conversationId":1},"history":"rewindable","fork":"asOf","createdAt":1}');
CREATE TABLE document_revisions (
			document_id INTEGER NOT NULL,
			seq INTEGER NOT NULL,
			kind TEXT NOT NULL CHECK (kind IN ('base', 'delta')),
			version INTEGER NOT NULL,
			content TEXT NOT NULL CHECK (json_valid(content)),
			PRIMARY KEY (document_id, seq)
		) STRICT;
INSERT INTO document_revisions VALUES(3,1,'base',1,'{"items":[]}');
INSERT INTO document_revisions VALUES(4,1,'base',1,'{"models":{},"tools":{}}');
INSERT INTO document_revisions VALUES(5,1,'base',1,'{"sessionId":"01a2a18c-1241-7454-88f4-3e0975276e80"}');
INSERT INTO document_revisions VALUES(6,1,'base',1,'{"model":{"provider":"faux","modelId":"faux-model"}}');
INSERT INTO document_revisions VALUES(2,2,'base',3,'{"run":{"taskId":9,"inputs":[8],"turns":0,"first":7}}');
INSERT INTO document_revisions VALUES(2,5,'delta',3,'[["s",["generation"],{"attempt":1}]]');
INSERT INTO document_revisions VALUES(2,6,'delta',3,'[["s",["generation","message"],{"role":"assistant","content":[{"type":"thinking","thinking":"né😀"}],"api":"faux:1798006641208:zd89291jmqi","provider":"faux","model":"faux-model","usage":{"input":0,"output":1009,"cacheRead":0,"cacheWrite":33,"totalTokens":1042,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},"stopReason":"pending","timestamp":1798006641238}]]');
INSERT INTO document_revisions VALUES(2,7,'delta',3,'[["a",["generation","message","content",0,"thinking"],"né😀né😀"]]');
INSERT INTO document_revisions VALUES(2,8,'delta',3,'[["a",["generation","message","content",0,"thinking"],"né😀né😀"]]');
INSERT INTO document_revisions VALUES(2,9,'delta',3,'[["a",["generation","message","content",0,"thinking"],"né😀né😀"]]');
INSERT INTO document_revisions VALUES(2,10,'delta',3,'[["p",["generation","message","content"],1,0,[{"type":"text","text":"né😀"}]],["a",["generation","message","content",0,"thinking"],"né😀"]]');
INSERT INTO document_revisions VALUES(2,11,'delta',3,'[["a",["generation","message","content",1,"text"],"né😀né😀"]]');
INSERT INTO document_revisions VALUES(2,12,'delta',3,'[["a",["generation","message","content",1,"text"],"né😀né😀"]]');
INSERT INTO document_revisions VALUES(2,13,'delta',3,'[["a",["generation","message","content",1,"text"],"né😀né😀"]]');
INSERT INTO document_revisions VALUES(2,14,'delta',3,'[["a",["generation","message","content",1,"text"],"né😀né😀"]]');
CREATE TABLE IF NOT EXISTS "tasks" (
			id INTEGER PRIMARY KEY,
			conversation_id INTEGER NOT NULL,
			kind TEXT NOT NULL,
			status TEXT NOT NULL CHECK (status IN ('pending', 'running', 'waiting', 'sleeping', 'completing', 'terminal')),
			abort_requested INTEGER NOT NULL CHECK (abort_requested IN (0, 1)),
			background INTEGER NOT NULL CHECK (background IN (0, 1)),
			record TEXT NOT NULL CHECK (json_valid(record))
		) STRICT;
INSERT INTO tasks VALUES(9,1,'pi.generation','running',0,0,'{"id":9,"conversationId":1,"kind":"pi.generation","version":3,"input":{},"background":false,"abortRequested":false,"state":{"status":"running","checkpoint":{"phase":"request","attempt":1,"model":{"provider":"faux","modelId":"faux-model"},"thinkingLevel":"off","streamOptions":{},"cutoff":10}},"startedAt":1798006641226}');
CREATE INDEX conversations_by_owner_conversation ON conversations (owner_conversation_id, id);
CREATE INDEX conversations_by_owner_task ON conversations (owner_task_id, id);
CREATE INDEX entries_by_conversation ON entries (conversation_id, id DESC);
CREATE INDEX entry_heads_by_conversation ON entries (conversation_id, id DESC) WHERE head IS NOT NULL;
CREATE INDEX submissions_by_request ON submissions (conversation_id, request_id);
CREATE INDEX submissions_by_conversation ON submissions (conversation_id, id);
CREATE INDEX submissions_by_status ON submissions (status, id);
CREATE INDEX documents_by_address
			ON documents (kind, scope_kind, owner_id, family, key_value, created_at DESC, retired_at);
CREATE INDEX documents_by_scope ON documents (scope_kind, owner_id, id);
CREATE INDEX documents_by_scope_kind ON documents (scope_kind, owner_id, kind, id);
CREATE INDEX document_revisions_by_kind ON document_revisions (document_id, kind, seq DESC);
CREATE INDEX tasks_by_status ON tasks (status, id);
CREATE INDEX tasks_by_conversation ON tasks (conversation_id, id);
CREATE INDEX tasks_by_kind ON tasks (kind, id);
CREATE INDEX tasks_by_abort_requested ON tasks (abort_requested, id);
CREATE INDEX tasks_by_background ON tasks (background, id);
COMMIT;
