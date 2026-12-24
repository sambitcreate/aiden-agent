-- Dumped from a session.sqlite the Electron app's createBotHarnessHost wrote (pi-durable 1.8.0, schema 3): one
-- answered turn, one stopped inside an unsafe tool call, a follow-up and a steer waiting behind it, and Aiden's own
-- documents. Schema 3 keeps indexed strings (kinds, request ids, document keys) as plain text.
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
INSERT INTO durable_metadata VALUES(1,'22',19);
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
INSERT INTO record_ids VALUES(11,'entry');
INSERT INTO record_ids VALUES(12,'document');
INSERT INTO record_ids VALUES(13,'document');
INSERT INTO record_ids VALUES(14,'entry');
INSERT INTO record_ids VALUES(15,'submission');
INSERT INTO record_ids VALUES(16,'task');
INSERT INTO record_ids VALUES(17,'entry');
INSERT INTO record_ids VALUES(18,'task');
INSERT INTO record_ids VALUES(19,'document');
INSERT INTO record_ids VALUES(20,'submission');
INSERT INTO record_ids VALUES(21,'submission');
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
INSERT INTO entries VALUES(7,1,NULL,3,'{"model":[{"role":"user","content":"hello","timestamp":1797980660530}],"kind":"pi.user","id":7,"conversationId":1}');
INSERT INTO entries VALUES(10,1,NULL,5,'{"model":[{"role":"system","content":"","toolsAdded":[{"name":"send_mail","description":"Send","parameters":{"type":"object","required":["to"],"properties":{"to":{"type":"string"}}}}],"timestamp":1797980660537}],"kind":"pi.system","id":10,"conversationId":1,"byTaskId":9}');
INSERT INTO entries VALUES(11,1,NULL,6,'{"model":[{"role":"assistant","content":[{"type":"text","text":"hi there"}],"api":"faux:1797980660355:qw8ey1a6yh","provider":"faux","model":"faux-model","usage":{"input":0,"output":2,"cacheRead":0,"cacheWrite":39,"totalTokens":41,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},"stopReason":"stop","timestamp":1797980660355,"thinkingLevel":"off"}],"kind":"pi.assistant","id":11,"conversationId":1,"byTaskId":9}');
INSERT INTO entries VALUES(14,1,NULL,9,'{"model":[{"role":"user","content":"second","timestamp":1797980660547}],"kind":"pi.user","id":14,"conversationId":1}');
INSERT INTO entries VALUES(17,1,NULL,12,'{"model":[{"role":"assistant","content":[{"type":"toolCall","id":"call-1","name":"send_mail","arguments":{"to":"a@example.com"}}],"api":"faux:1797980660355:qw8ey1a6yh","provider":"faux","model":"faux-model","usage":{"input":0,"output":8,"cacheRead":39,"cacheWrite":8,"totalTokens":55,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},"stopReason":"toolUse","timestamp":1797980660355,"thinkingLevel":"off"}],"kind":"pi.assistant","id":17,"conversationId":1,"byTaskId":16}');
CREATE TABLE submissions (
			id INTEGER PRIMARY KEY,
			conversation_id INTEGER NOT NULL,
			request_id TEXT,
			status TEXT NOT NULL CHECK (status IN ('queued', 'placed', 'done', 'unanswered')),
			record TEXT NOT NULL CHECK (json_valid(record))
		) STRICT;
INSERT INTO submissions VALUES(8,1,'desk-1','done','{"conversationId":1,"requestId":"desk-1","type":"input","status":"done","entry":7,"id":8,"answer":11}');
INSERT INTO submissions VALUES(15,1,'desk-2','placed','{"conversationId":1,"requestId":"desk-2","type":"input","status":"placed","entry":14,"id":15}');
INSERT INTO submissions VALUES(20,1,'desk-3','queued','{"conversationId":1,"requestId":"desk-3","type":"input","status":"queued","id":20}');
INSERT INTO submissions VALUES(21,1,'desk-4','queued','{"conversationId":1,"requestId":"desk-4","type":"input","status":"queued","id":21}');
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
INSERT INTO documents VALUES(12,'aiden.cost-receipt-scope',0,'','conversation',1,7,NULL,'{"id":12,"kind":"aiden.cost-receipt-scope","scope":{"kind":"conversation","conversationId":1},"history":"latest","fork":"initial","createdAt":7}');
INSERT INTO documents VALUES(13,'aiden.resume-operations',0,'','conversation',1,8,NULL,'{"id":13,"kind":"aiden.resume-operations","scope":{"kind":"conversation","conversationId":1},"history":"latest","fork":"initial","createdAt":8}');
INSERT INTO documents VALUES(19,'aiden.execution-binding',0,'','task',16,15,NULL,'{"id":19,"kind":"aiden.execution-binding","scope":{"kind":"task","taskId":16},"createdAt":15}');
CREATE TABLE document_revisions (
			document_id INTEGER NOT NULL,
			seq INTEGER NOT NULL,
			kind TEXT NOT NULL CHECK (kind IN ('base', 'delta')),
			version INTEGER NOT NULL,
			content TEXT NOT NULL CHECK (json_valid(content)),
			PRIMARY KEY (document_id, seq)
		) STRICT;
INSERT INTO document_revisions VALUES(3,1,'base',1,'{"items":[]}');
INSERT INTO document_revisions VALUES(5,1,'base',1,'{"sessionId":"01a29fff-a32d-723c-a695-061ebc4432a3"}');
INSERT INTO document_revisions VALUES(6,1,'base',1,'{}');
INSERT INTO document_revisions VALUES(6,2,'base',1,'{"model":{"provider":"faux","modelId":"faux-model"}}');
INSERT INTO document_revisions VALUES(12,7,'base',1,'{"nonce":"8cdaada2-e5e3-46a6-961b-c7f400dda294"}');
INSERT INTO document_revisions VALUES(13,8,'base',1,'{"receipts":[{"id":"resume-1","signature":"8dceae975ac87c34813217d3e0a744658f58e1c83540d949a92daef4715303dc","acceptedAt":1797379101000,"expiresAt":1797465501000}]}');
INSERT INTO document_revisions VALUES(2,12,'base',3,'{"run":{"taskId":16,"inputs":[15],"turns":1,"first":14},"tools":[{"callId":"call-1","name":"send_mail","taskId":18,"status":"pending"}]}');
INSERT INTO document_revisions VALUES(4,12,'base',1,'{"models":{"faux/faux-model":{"input":0,"output":10,"cacheRead":39,"cacheWrite":47,"totalTokens":96,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}}},"tools":{}}');
INSERT INTO document_revisions VALUES(19,15,'base',1,'{"claimId":"claim-1","requestId":"desk-2","dispatchGeneration":1}');
INSERT INTO document_revisions VALUES(19,16,'delta',1,'[["s",["dispatchGeneration"],2]]');
INSERT INTO document_revisions VALUES(3,17,'delta',1,'[["p",["items"],0,0,[{"id":20,"mode":"followUp","content":"waiting one"}]]]');
INSERT INTO document_revisions VALUES(2,17,'delta',3,'[["s",["tools",0,"status"],"running"]]');
INSERT INTO document_revisions VALUES(3,18,'delta',1,'[["p",["items"],1,0,[{"id":21,"mode":"steer","content":[{"type":"text","text":"steer me"}],"entry":{"kind":"aiden.person-input","data":{"a":1}}}]]]');
CREATE TABLE IF NOT EXISTS "tasks" (
			id INTEGER PRIMARY KEY,
			conversation_id INTEGER NOT NULL,
			kind TEXT NOT NULL,
			status TEXT NOT NULL CHECK (status IN ('pending', 'running', 'waiting', 'sleeping', 'completing', 'terminal')),
			abort_requested INTEGER NOT NULL CHECK (abort_requested IN (0, 1)),
			background INTEGER NOT NULL CHECK (background IN (0, 1)),
			record TEXT NOT NULL CHECK (json_valid(record))
		) STRICT;
INSERT INTO tasks VALUES(9,1,'pi.generation','terminal',0,0,'{"id":9,"conversationId":1,"kind":"pi.generation","version":3,"input":{},"background":false,"abortRequested":false,"state":{"status":"terminal","outcome":{"status":"completed","result":{"entryId":11}}},"startedAt":1797980660534,"endedAt":1797980660543}');
INSERT INTO tasks VALUES(16,1,'pi.generation','waiting',0,0,'{"id":16,"conversationId":1,"kind":"pi.generation","version":3,"input":{},"background":false,"abortRequested":false,"state":{"status":"waiting","checkpoint":{"phase":"tools","assistant":17,"tools":[18],"pending":[]},"on":[18],"policy":"allSettled"},"startedAt":1797980660548}');
INSERT INTO tasks VALUES(18,1,'pi.tool','running',0,0,'{"id":18,"conversationId":1,"kind":"pi.tool","version":4,"input":{"kind":"model","assistant":17,"callId":"call-1"},"owner":16,"background":false,"abortRequested":false,"state":{"status":"running","checkpoint":{"phase":"execute","arguments":{"to":"a@example.com"},"replay":"unsafe"}},"startedAt":1797980660552}');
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
