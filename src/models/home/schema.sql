CREATE TABLE files (
  id INTEGER PRIMARY KEY,
  path TEXT NOT NULL UNIQUE,
  size INTEGER NOT NULL,
  mtime_ns INTEGER NOT NULL,
  ctime_ns INTEGER NOT NULL,
  names_only INTEGER NOT NULL,
  mime TEXT,
  metadata TEXT,
  status TEXT NOT NULL DEFAULT 'pending',
  error TEXT
);
CREATE INDEX files_pending ON files (mtime_ns) WHERE status = 'pending';
CREATE VIRTUAL TABLE file_text USING fts5 (title, author, body, tokenize = 'trigram');
-- The distinct characters and pairs of adjacent characters in each file, for finding words
-- that are too short for the trigrams of file_text. See grams() in index.rs.
CREATE VIRTUAL TABLE file_grams USING fts5 (
  grams, content = '', contentless_delete = 1, detail = none, tokenize = 'ascii'
);
