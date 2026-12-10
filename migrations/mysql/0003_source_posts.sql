-- Source identities and independently archived media, separate from saved posts.
-- The SQLite equivalent is migrations/0033_source_posts.sql; the backfill of
-- existing posts runs in src/db/migrate/source_posts.rs, which builds each
-- source's tag list per post.
--
-- MySQL DDL commits implicitly, so every statement here must be safe to retry
-- after a crash before the version row was written. The jobs column is
-- therefore added by the Rust upgrade step (source_posts::ensure_jobs_column)
-- under an information_schema guard: ALTER TABLE ... ADD COLUMN cannot be
-- repeated, and the runner's session migration lock keeps the guard race-free
-- across processes. MySQL cascades don't fire DELETE triggers; the unowned-source
-- cleanup happens in db::posts::delete.

CREATE TABLE IF NOT EXISTS source_posts (
    id                BIGINT NOT NULL AUTO_INCREMENT,
    source            VARCHAR(64) NOT NULL,
    source_id         VARCHAR(255) NOT NULL,
    url               TEXT,
    caption_url       TEXT,
    title             TEXT,
    description       MEDIUMTEXT,
    rating            VARCHAR(32) NOT NULL DEFAULT 'sfw',
    posted_at         VARCHAR(64),
    tags_json         MEDIUMTEXT NOT NULL,
    author_source_id  VARCHAR(255),
    author_name       TEXT,
    author_handle     TEXT,
    author_url        TEXT,
    raw_json          MEDIUMTEXT,
    notes             MEDIUMTEXT,
    submitted_by      BIGINT,
    imported_at       VARCHAR(64) NOT NULL,
    updated_at        VARCHAR(64) NOT NULL,
    metadata_legacy   BIGINT NOT NULL DEFAULT 0,
    owns_media        BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (id),
    UNIQUE KEY uq_source_posts_source (source, source_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS saved_post_sources (
    post_id        BIGINT NOT NULL,
    source_post_id BIGINT NOT NULL,
    PRIMARY KEY (post_id, source_post_id),
    KEY idx_saved_post_sources_source (source_post_id, post_id),
    CONSTRAINT fk_saved_post_sources_post FOREIGN KEY (post_id) REFERENCES posts (id) ON DELETE CASCADE,
    CONSTRAINT fk_saved_post_sources_source FOREIGN KEY (source_post_id) REFERENCES source_posts (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

-- Only independent source snapshots own extra refs in this compatibility
-- release. Default imports and migrated sources read the saved post's archive.
-- The poster needs no foreign key, matching media.poster_hash.
CREATE TABLE IF NOT EXISTS source_media (
    source_post_id BIGINT NOT NULL,
    ordinal        BIGINT NOT NULL,
    blob_hash      VARCHAR(128) NOT NULL,
    mime           VARCHAR(128),
    width          BIGINT,
    height         BIGINT,
    is_video       BIGINT NOT NULL,
    poster_hash    VARCHAR(128),
    `sensitive`    BIGINT NOT NULL,
    meta_json      MEDIUMTEXT,
    PRIMARY KEY (source_post_id, ordinal),
    KEY idx_source_media_hash (blob_hash),
    KEY idx_source_media_poster (poster_hash),
    CONSTRAINT fk_source_media_source FOREIGN KEY (source_post_id) REFERENCES source_posts (id) ON DELETE CASCADE,
    CONSTRAINT fk_source_media_blob FOREIGN KEY (blob_hash) REFERENCES blobs (hash)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;
