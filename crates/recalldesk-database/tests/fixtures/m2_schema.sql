-- Historical M2 schema extracted from main (ca22f0a). Do not edit.

CREATE TABLE roots(id INTEGER PRIMARY KEY, path BLOB NOT NULL UNIQUE, display_path TEXT NOT NULL, max_depth INTEGER NOT NULL CHECK(max_depth BETWEEN 0 AND 256), exclude_hidden INTEGER NOT NULL CHECK(exclude_hidden IN (0,1)), enabled INTEGER NOT NULL CHECK(enabled IN (0,1)));
CREATE TABLE sessions(id INTEGER PRIMARY KEY, root_id INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE, state TEXT NOT NULL CHECK(state IN ('pending','running','completed','partial','cancelled','failed','interrupted')), started_ms INTEGER, ended_ms INTEGER, files_written INTEGER NOT NULL DEFAULT 0 CHECK(files_written >= 0), files_discovered INTEGER NOT NULL DEFAULT 0 CHECK(files_discovered >= 0), files_skipped INTEGER NOT NULL DEFAULT 0 CHECK(files_skipped >= 0), errors INTEGER NOT NULL DEFAULT 0 CHECK(errors >= 0), UNIQUE(id,root_id));
CREATE TABLE files(id INTEGER PRIMARY KEY, path BLOB NOT NULL UNIQUE, display_path TEXT NOT NULL, filename BLOB NOT NULL, display_filename TEXT NOT NULL, search_filename TEXT NOT NULL, extension BLOB, parent BLOB, size INTEGER NOT NULL CHECK(size >= 0), created_s INTEGER, created_ns INTEGER, modified_s INTEGER, modified_ns INTEGER, accessed_s INTEGER, accessed_ns INTEGER, kind TEXT NOT NULL CHECK(kind = 'file'), hidden INTEGER NOT NULL CHECK(hidden IN (0,1)), read_only INTEGER NOT NULL CHECK(read_only IN (0,1)), availability TEXT NOT NULL DEFAULT 'observed');
CREATE TABLE memberships(root_id INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE, file_id INTEGER NOT NULL REFERENCES files(id), last_session_id INTEGER NOT NULL, PRIMARY KEY(root_id,file_id), FOREIGN KEY(last_session_id,root_id) REFERENCES sessions(id,root_id));
CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY, applied_ms INTEGER NOT NULL);
CREATE INDEX memberships_file ON memberships(file_id);
CREATE INDEX sessions_root ON sessions(root_id);
INSERT INTO schema_migrations VALUES(1,0);
PRAGMA application_id=1380205362;
PRAGMA user_version=1;
