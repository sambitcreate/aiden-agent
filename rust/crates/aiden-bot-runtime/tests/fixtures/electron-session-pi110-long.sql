-- Dumped like electron-session-pi110.sql: two answered turns, a compaction that keeps a pi.system entry, one more
-- turn (its pi.system entry omits the kept one), and a turn killed while a safe tool waits for the unsafe tool it
-- called by the name a script gave it, so the open pi.tool tasks have `namespace` and `tool`.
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
INSERT INTO durable_metadata VALUES(1,'32',30);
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
INSERT INTO record_ids VALUES(12,'entry');
INSERT INTO record_ids VALUES(13,'submission');
INSERT INTO record_ids VALUES(14,'task');
INSERT INTO record_ids VALUES(15,'entry');
INSERT INTO record_ids VALUES(16,'entry');
INSERT INTO record_ids VALUES(17,'task');
INSERT INTO record_ids VALUES(18,'entry');
INSERT INTO record_ids VALUES(19,'submission');
INSERT INTO record_ids VALUES(20,'entry');
INSERT INTO record_ids VALUES(21,'submission');
INSERT INTO record_ids VALUES(22,'task');
INSERT INTO record_ids VALUES(23,'entry');
INSERT INTO record_ids VALUES(24,'entry');
INSERT INTO record_ids VALUES(25,'entry');
INSERT INTO record_ids VALUES(26,'submission');
INSERT INTO record_ids VALUES(27,'task');
INSERT INTO record_ids VALUES(28,'entry');
INSERT INTO record_ids VALUES(29,'task');
INSERT INTO record_ids VALUES(30,'document');
INSERT INTO record_ids VALUES(31,'task');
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
INSERT INTO entries VALUES(7,1,NULL,3,'{"model":[{"role":"user","content":"hello","timestamp":1798519398850}],"kind":"pi.user","id":7,"conversationId":1}');
INSERT INTO entries VALUES(10,1,NULL,5,'{"model":[{"role":"system","content":"","sections":{"mood":"<mood>\ncalm\n</mood>"},"toolsAdded":[{"name":"send_mail","description":"Send","parameters":{"type":"object","properties":{"to":{"type":"string"}}}},{"name":"ask_mailbox","description":"Asks the mailbox","parameters":{"type":"object","properties":{}}},{"name":"mailbox__send_mail","description":"Send","parameters":{"type":"object","properties":{"to":{"type":"string"}}}}],"timestamp":1798519398858}],"kind":"pi.system","id":10,"conversationId":1,"byTaskId":9}');
INSERT INTO entries VALUES(11,1,NULL,6,'{"model":[{"role":"assistant","content":[{"type":"text","text":"hi there"}],"api":"faux:1798519398796:8boc0783grj","provider":"faux","model":"faux-model","usage":{"input":0,"output":2,"cacheRead":0,"cacheWrite":98,"totalTokens":100,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},"stopReason":"stop","timestamp":1798519398796,"thinkingLevel":"off"}],"kind":"pi.assistant","id":11,"conversationId":1,"byTaskId":9}');
INSERT INTO entries VALUES(12,1,NULL,7,'{"model":[{"role":"user","content":"second","timestamp":1798519398864}],"kind":"pi.user","id":12,"conversationId":1}');
INSERT INTO entries VALUES(15,1,NULL,9,'{"model":[{"role":"system","content":"","sections":{"mood":"<mood>\nbusy\n</mood>"},"timestamp":1798519398867}],"kind":"pi.system","id":15,"conversationId":1,"byTaskId":14}');
INSERT INTO entries VALUES(16,1,NULL,10,'{"model":[{"role":"assistant","content":[{"type":"text","text":"still here"}],"api":"faux:1798519398796:8boc0783grj","provider":"faux","model":"faux-model","usage":{"input":0,"output":3,"cacheRead":98,"cacheWrite":15,"totalTokens":116,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},"stopReason":"stop","timestamp":1798519398796,"thinkingLevel":"off"}],"kind":"pi.assistant","id":16,"conversationId":1,"byTaskId":14}');
INSERT INTO entries VALUES(18,1,11,14,'{"kind":"pi.compaction","model":[{"role":"user","content":[{"type":"text","text":"The conversation history before this point was compacted into the following summary:\n\n<summary>\nThey said hello.\n</summary>"}],"timestamp":1798519398873}],"data":{"reason":"manual"},"id":18,"conversationId":1,"head":11,"byTaskId":17}');
INSERT INTO entries VALUES(20,1,NULL,15,'{"model":[{"role":"user","content":"third","timestamp":1798519398894}],"kind":"pi.user","id":20,"conversationId":1}');
INSERT INTO entries VALUES(23,1,NULL,17,'{"model":[{"role":"system","content":"","sections":{"mood":"<mood>\ntired\n</mood>"},"toolsAdded":[{"name":"send_mail","description":"Send","parameters":{"type":"object","properties":{"to":{"type":"string"}}}},{"name":"ask_mailbox","description":"Asks the mailbox","parameters":{"type":"object","properties":{}}},{"name":"mailbox__send_mail","description":"Send","parameters":{"type":"object","properties":{"to":{"type":"string"}}}}],"timestamp":1798519398896}],"edits":[{"target":15,"action":"omit"}],"kind":"pi.system","id":23,"conversationId":1,"byTaskId":22}');
INSERT INTO entries VALUES(24,1,NULL,18,'{"model":[{"role":"assistant","content":[{"type":"text","text":"after the summary"}],"api":"faux:1798519398796:8boc0783grj","provider":"faux","model":"faux-model","usage":{"input":0,"output":5,"cacheRead":4,"cacheWrite":140,"totalTokens":149,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},"stopReason":"stop","timestamp":1798519398796,"thinkingLevel":"off"}],"kind":"pi.assistant","id":24,"conversationId":1,"byTaskId":22}');
INSERT INTO entries VALUES(25,1,NULL,19,'{"model":[{"role":"user","content":"fourth","timestamp":1798519398898}],"kind":"pi.user","id":25,"conversationId":1}');
INSERT INTO entries VALUES(28,1,NULL,22,'{"model":[{"role":"assistant","content":[{"type":"toolCall","id":"call-1","name":"ask_mailbox","arguments":{}}],"api":"faux:1798519398796:8boc0783grj","provider":"faux","model":"faux-model","usage":{"input":0,"output":4,"cacheRead":144,"cacheWrite":11,"totalTokens":159,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},"stopReason":"toolUse","timestamp":1798519398796,"thinkingLevel":"off"}],"kind":"pi.assistant","id":28,"conversationId":1,"byTaskId":27}');
CREATE TABLE submissions (
			id INTEGER PRIMARY KEY,
			conversation_id INTEGER NOT NULL,
			request_id TEXT,
			status TEXT NOT NULL CHECK (status IN ('queued', 'placed', 'done', 'unanswered')),
			record TEXT NOT NULL CHECK (json_valid(record))
		) STRICT;
INSERT INTO submissions VALUES(8,1,'desk-1','done','{"conversationId":1,"requestId":"desk-1","type":"input","status":"done","entry":7,"id":8,"answer":11}');
INSERT INTO submissions VALUES(13,1,'desk-2','done','{"conversationId":1,"requestId":"desk-2","type":"input","status":"done","entry":12,"id":13,"answer":16}');
INSERT INTO submissions VALUES(19,1,'compaction:17','done','{"conversationId":1,"requestId":"compaction:17","type":"write","status":"done","entry":18,"id":19}');
INSERT INTO submissions VALUES(21,1,'desk-3','done','{"conversationId":1,"requestId":"desk-3","type":"input","status":"done","entry":20,"id":21,"answer":24}');
INSERT INTO submissions VALUES(26,1,'desk-4','placed','{"conversationId":1,"requestId":"desk-4","type":"input","status":"placed","entry":25,"id":26}');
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
INSERT INTO documents VALUES(30,'pi.tool.nested-call',1,'1','task',29,26,NULL,'{"id":30,"kind":"pi.tool.nested-call","key":"1","scope":{"kind":"task","taskId":29},"createdAt":26}');
CREATE TABLE document_revisions (
			document_id INTEGER NOT NULL,
			seq INTEGER NOT NULL,
			kind TEXT NOT NULL CHECK (kind IN ('base', 'delta')),
			version INTEGER NOT NULL,
			content TEXT NOT NULL CHECK (json_valid(content)),
			PRIMARY KEY (document_id, seq)
		) STRICT;
INSERT INTO document_revisions VALUES(3,1,'base',1,'{"items":[]}');
INSERT INTO document_revisions VALUES(5,1,'base',1,'{"sessionId":"01a2c01c-21bd-73e3-a34d-01e89ff191b4"}');
INSERT INTO document_revisions VALUES(6,1,'base',1,'{}');
INSERT INTO document_revisions VALUES(6,2,'base',1,'{"model":{"provider":"faux","modelId":"faux-model"}}');
INSERT INTO document_revisions VALUES(2,22,'base',4,'{"run":{"taskId":27,"inputs":[26],"turns":1,"first":25},"tools":[{"callId":"call-1","name":"ask_mailbox","taskId":29,"status":"pending"}]}');
INSERT INTO document_revisions VALUES(4,22,'base',1,'{"models":{"faux/faux-model":{"input":341,"output":18,"cacheRead":246,"cacheWrite":264,"totalTokens":869,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}}},"tools":{}}');
INSERT INTO document_revisions VALUES(30,26,'base',1,'{"kind":"nested","taskId":31}');
INSERT INTO document_revisions VALUES(2,26,'delta',4,'[["s",["tools",0,"status"],"running"],["s",["nestedTools"],[{"callId":"call-1/1","parentCallId":"call-1","parentTaskId":29,"name":"mailbox__sendMail","taskId":31,"arguments":{"to":"a@example.com"},"status":"pending"}]]]');
INSERT INTO document_revisions VALUES(2,29,'delta',4,'[["s",["nestedTools",0,"status"],"running"],["s",["nestedTools",0,"name"],"mailbox__send_mail"],["s",["nestedTools",0,"output"],"sending\n"]]');
CREATE TABLE IF NOT EXISTS "tasks" (
			id INTEGER PRIMARY KEY,
			conversation_id INTEGER NOT NULL,
			kind TEXT NOT NULL,
			status TEXT NOT NULL CHECK (status IN ('pending', 'running', 'waiting', 'sleeping', 'completing', 'terminal')),
			abort_requested INTEGER NOT NULL CHECK (abort_requested IN (0, 1)),
			background INTEGER NOT NULL CHECK (background IN (0, 1)),
			record TEXT NOT NULL CHECK (json_valid(record))
		) STRICT;
INSERT INTO tasks VALUES(9,1,'pi.generation','terminal',0,0,'{"id":9,"conversationId":1,"kind":"pi.generation","version":3,"input":{},"background":false,"abortRequested":false,"state":{"status":"terminal","outcome":{"status":"completed","result":{"entryId":11}}},"startedAt":1798519398855,"endedAt":1798519398863}');
INSERT INTO tasks VALUES(14,1,'pi.generation','terminal',0,0,'{"id":14,"conversationId":1,"kind":"pi.generation","version":3,"input":{},"background":false,"abortRequested":false,"state":{"status":"terminal","outcome":{"status":"completed","result":{"entryId":16}}},"startedAt":1798519398866,"endedAt":1798519398868}');
INSERT INTO tasks VALUES(17,1,'pi.compaction','terminal',0,0,'{"id":17,"conversationId":1,"kind":"pi.compaction","version":1,"input":{"reason":"manual"},"background":false,"abortRequested":false,"state":{"status":"terminal","outcome":{"status":"completed","result":{"submissionId":19}}},"startedAt":1798519398871,"endedAt":1798519398873}');
INSERT INTO tasks VALUES(22,1,'pi.generation','terminal',0,0,'{"id":22,"conversationId":1,"kind":"pi.generation","version":3,"input":{},"background":false,"abortRequested":false,"state":{"status":"terminal","outcome":{"status":"completed","result":{"entryId":24}}},"startedAt":1798519398895,"endedAt":1798519398897}');
INSERT INTO tasks VALUES(27,1,'pi.generation','waiting',0,0,'{"id":27,"conversationId":1,"kind":"pi.generation","version":3,"input":{},"background":false,"abortRequested":false,"state":{"status":"waiting","checkpoint":{"phase":"tools","assistant":28,"tools":[29],"pending":[]},"on":[29],"policy":"allSettled"},"startedAt":1798519398899}');
INSERT INTO tasks VALUES(29,1,'pi.tool','running',0,0,'{"id":29,"conversationId":1,"kind":"pi.tool","version":5,"input":{"kind":"model","assistant":28,"callId":"call-1"},"owner":27,"background":false,"abortRequested":false,"state":{"status":"running","checkpoint":{"phase":"execute","arguments":{},"replay":"safe"}},"startedAt":1798519398902,"memos":{"pi.tool.madeNestedCalls":true}}');
INSERT INTO tasks VALUES(31,1,'pi.tool','running',0,0,'{"id":31,"conversationId":1,"kind":"pi.tool","version":5,"input":{"kind":"nested","parent":29,"parentCallId":"call-1","key":"1","call":{"type":"toolCall","id":"call-1/1","name":"mailbox__sendMail","arguments":{"to":"a@example.com"}},"namespace":"mailbox"},"owner":29,"background":false,"abortRequested":false,"state":{"status":"running","checkpoint":{"phase":"execute","arguments":{"to":"a@example.com"},"replay":"unsafe","tool":"mailbox__send_mail"}},"startedAt":1798519398905}');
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
