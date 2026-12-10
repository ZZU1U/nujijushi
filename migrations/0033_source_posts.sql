-- Keep existing posts, queue IDs and deliveries unchanged. A source gets its
-- own identity; the existing posts table still represents the saved posts.
--
-- 0030-0032 are the watch, recurring-media and artist-tag migrations; this one
-- is appended last so existing archives keep their numbers.
CREATE TABLE source_posts (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    source            TEXT NOT NULL,
    source_id         TEXT NOT NULL,
    url               TEXT,
    caption_url       TEXT,
    title             TEXT,
    description       TEXT,
    rating            TEXT NOT NULL,
    posted_at         TEXT,
    tags_json         TEXT NOT NULL DEFAULT '[]',
    author_source_id  TEXT,
    author_name       TEXT,
    author_handle     TEXT,
    author_url        TEXT,
    raw_json          TEXT,
    notes             TEXT,
    submitted_by      INTEGER,
    imported_at       TEXT NOT NULL,
    updated_at        TEXT NOT NULL,
    metadata_legacy   INTEGER NOT NULL DEFAULT 0 CHECK (metadata_legacy IN (0, 1)),
    owns_media        INTEGER NOT NULL DEFAULT 0 CHECK (owns_media IN (0, 1)),
    UNIQUE (source, source_id)
);

CREATE TABLE saved_post_sources (
    post_id        INTEGER NOT NULL REFERENCES posts (id) ON DELETE CASCADE,
    source_post_id INTEGER NOT NULL REFERENCES source_posts (id) ON DELETE CASCADE,
    PRIMARY KEY (post_id, source_post_id)
);
CREATE INDEX idx_saved_post_sources_source ON saved_post_sources (source_post_id, post_id);

-- Only independent source snapshots own extra refs in this compatibility
-- release. Default imports and migrated sources use the saved post's archive.
CREATE TABLE source_media (
    source_post_id INTEGER NOT NULL REFERENCES source_posts (id) ON DELETE CASCADE,
    ordinal        INTEGER NOT NULL,
    blob_hash      TEXT NOT NULL REFERENCES blobs (hash),
    mime           TEXT,
    width          INTEGER,
    height         INTEGER,
    is_video       INTEGER NOT NULL,
    poster_hash    TEXT REFERENCES blobs (hash),
    sensitive      INTEGER NOT NULL,
    meta_json      TEXT,
    PRIMARY KEY (source_post_id, ordinal)
);
CREATE INDEX idx_source_media_hash ON source_media (blob_hash);
CREATE INDEX idx_source_media_poster ON source_media (poster_hash) WHERE poster_hash IS NOT NULL;

INSERT INTO source_posts (source, source_id, url, caption_url, title, description, rating,
    posted_at, tags_json, author_source_id, author_name, author_handle, author_url,
    raw_json, submitted_by, imported_at, updated_at, metadata_legacy)
SELECT p.source, p.source_id, p.url, p.caption_url,
    CASE WHEN p.title_edited = 0 THEN p.title END,
    CASE WHEN p.description_edited = 0 THEN p.description END,
    p.rating, p.posted_at,
    (SELECT json_group_array(t.name) FROM post_tags pt JOIN tags t ON t.id = pt.tag_id
        WHERE pt.post_id = p.id AND pt.origin = 'source'),
    a.source_id, a.name, a.handle, a.url, p.raw_json, p.submitted_by,
    p.imported_at, p.updated_at, 1
FROM posts p LEFT JOIN authors a ON a.id = p.author_id ORDER BY p.id;

INSERT INTO saved_post_sources (post_id, source_post_id)
SELECT p.id, s.id FROM posts p JOIN source_posts s
  ON s.source = p.source AND s.source_id = p.source_id;

-- A saved-only archive keeps its old deletion semantics. An independent source
-- snapshot survives removal of its saved post. The cleanup cannot be a trigger:
-- MySQL has none, and the delete is transactional in db::posts::delete, which
-- reaps the unowned, unlinked sources it collected before the post cascaded.
ALTER TABLE jobs ADD COLUMN source_post_id INTEGER REFERENCES source_posts (id) ON DELETE SET NULL;
CREATE INDEX idx_jobs_source_post ON jobs (source_post_id);
