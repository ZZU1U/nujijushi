-- MySQL server baseline for nujijushi: the complete final schema, because server
-- backends have no legacy installs to migrate from. The SQLite schema in
-- migrations/000N_*.sql is the source of truth, and a schema change must add a
-- new numbered file here AND the matching SQLite migration.
--
-- MySQL-specific notes:
--  * indexed / defaulted text columns are VARCHAR (MySQL cannot index TEXT or
--    give it a DEFAULT). watched_sources.url is capped at 700 characters so the
--    utf8mb4 unique key stays under InnoDB's 3072-byte limit,
--  * jobs.watch_active_key is a MySQL-only VIRTUAL column that reproduces the
--    SQLite partial unique index idx_jobs_watch_active,
--  * partial indexes that are not unique become full indexes (MySQL has no
--    partial indexes),
--  * there are no triggers: the queue alert rearming runs in application code,
--  * tables use utf8mb4_0900_ai_ci, so LIKE and comparisons are case
--    insensitive like SQLite's default LIKE. Unique keys are therefore case
--    insensitive as well.

CREATE TABLE IF NOT EXISTS authors (
    id          BIGINT NOT NULL AUTO_INCREMENT,
    source      VARCHAR(64) NOT NULL,
    source_id   VARCHAR(255) NOT NULL,
    name        TEXT,
    handle      TEXT,
    url         TEXT,
    blocked     BIGINT NOT NULL DEFAULT 0,
    created_at  VARCHAR(64) NOT NULL,
    PRIMARY KEY (id),
    UNIQUE KEY uq_authors_source (source, source_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS blobs (
    hash       VARCHAR(128) NOT NULL,
    ext        VARCHAR(32) NOT NULL,
    bytes      BIGINT NOT NULL,
    created_at VARCHAR(64) NOT NULL,
    PRIMARY KEY (hash)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS tags (
    id      BIGINT NOT NULL AUTO_INCREMENT,
    name    VARCHAR(255) NOT NULL,
    display TEXT,
    PRIMARY KEY (id),
    UNIQUE KEY uq_tags_name (name)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS tag_aliases (
    from_tag VARCHAR(255) NOT NULL,
    to_tag   VARCHAR(255) NOT NULL,
    PRIMARY KEY (from_tag)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS tag_rules (
    tag    VARCHAR(255) NOT NULL,
    action VARCHAR(64) NOT NULL,
    note   TEXT,
    PRIMARY KEY (tag)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS settings (
    `key` VARCHAR(255) NOT NULL,
    value MEDIUMTEXT,
    PRIMARY KEY (`key`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS posts (
    id                  BIGINT NOT NULL AUTO_INCREMENT,
    source              VARCHAR(64) NOT NULL,
    source_id           VARCHAR(255) NOT NULL,
    url                 TEXT,
    author_id           BIGINT,
    title               TEXT,
    description         MEDIUMTEXT,
    rating              VARCHAR(32) NOT NULL DEFAULT 'sfw',
    posted_at           VARCHAR(64),
    imported_at         VARCHAR(64) NOT NULL,
    updated_at          VARCHAR(64) NOT NULL,
    nsfw_override       BIGINT,
    state               VARCHAR(32) NOT NULL DEFAULT 'new',
    notes               MEDIUMTEXT,
    raw_json            MEDIUMTEXT,
    submitted_by        BIGINT,
    operator_import     BIGINT CHECK (operator_import IN (0, 1)),
    title_edited        BIGINT NOT NULL DEFAULT 0 CHECK (title_edited IN (0, 1)),
    description_edited  BIGINT NOT NULL DEFAULT 0 CHECK (description_edited IN (0, 1)),
    caption_url         TEXT,
    keep_local_until    VARCHAR(64),
    PRIMARY KEY (id),
    UNIQUE KEY uq_posts_source (source, source_id),
    KEY idx_posts_state (state, imported_at DESC),
    KEY idx_posts_author (author_id),
    KEY idx_posts_imported (imported_at DESC, id DESC),
    CONSTRAINT fk_posts_author FOREIGN KEY (author_id) REFERENCES authors (id) ON DELETE SET NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS media (
    id                  BIGINT NOT NULL AUTO_INCREMENT,
    post_id             BIGINT NOT NULL,
    ordinal             BIGINT NOT NULL,
    blob_hash           VARCHAR(128) NOT NULL,
    mime                TEXT,
    width               BIGINT,
    height              BIGINT,
    is_video            BIGINT NOT NULL DEFAULT 0,
    poster_hash         VARCHAR(128),
    `sensitive`         BIGINT NOT NULL DEFAULT 0,
    meta_json           MEDIUMTEXT,
    duplicate_indexed   BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (id),
    UNIQUE KEY uq_media_post_ordinal (post_id, ordinal),
    KEY idx_media_blob (blob_hash, post_id, ordinal),
    KEY idx_media_duplicate_pending (id),
    CONSTRAINT fk_media_post FOREIGN KEY (post_id) REFERENCES posts (id) ON DELETE CASCADE,
    CONSTRAINT fk_media_blob FOREIGN KEY (blob_hash) REFERENCES blobs (hash)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS channels (
    id                      BIGINT NOT NULL AUTO_INCREMENT,
    title                   TEXT NOT NULL,
    tg_id                   VARCHAR(64) NOT NULL,
    enabled                 BIGINT NOT NULL DEFAULT 1,
    paused                  BIGINT NOT NULL DEFAULT 0,
    interval_minutes        BIGINT NOT NULL DEFAULT 180,
    posts_per_slot          BIGINT NOT NULL DEFAULT 1,
    active_from             VARCHAR(16) NOT NULL DEFAULT '09:00',
    active_to               VARCHAR(16) NOT NULL DEFAULT '23:00',
    tz                      VARCHAR(64) NOT NULL DEFAULT 'UTC',
    daily_cap               BIGINT NOT NULL DEFAULT 0,
    jitter_secs             BIGINT NOT NULL DEFAULT 0,
    artist_cooldown         BIGINT NOT NULL DEFAULT 3,
    nsfw_policy             VARCHAR(32) NOT NULL DEFAULT 'spoil',
    min_media               BIGINT NOT NULL DEFAULT 0,
    blocked_tags            VARCHAR(2048) NOT NULL DEFAULT '',
    required_tags           VARCHAR(2048) NOT NULL DEFAULT '',
    parse_mode              VARCHAR(32) NOT NULL DEFAULT 'html',
    template_name           VARCHAR(64) NOT NULL DEFAULT 'default',
    template                MEDIUMTEXT,
    attribution             VARCHAR(32) NOT NULL DEFAULT 'footer',
    tag_style               VARCHAR(32) NOT NULL DEFAULT 'hashtags',
    max_tags                BIGINT NOT NULL DEFAULT 10,
    silent                  BIGINT NOT NULL DEFAULT 0,
    protect                 BIGINT NOT NULL DEFAULT 0,
    include_source_tag      BIGINT NOT NULL DEFAULT 1,
    last_sent_at            VARCHAR(64),
    next_due_at             VARCHAR(64),
    consecutive_failures    BIGINT NOT NULL DEFAULT 0,
    created_at              VARCHAR(64) NOT NULL,
    alias                   VARCHAR(255),
    discovered              BIGINT NOT NULL DEFAULT 0,
    empty_alert_handled     BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (id),
    UNIQUE KEY uq_channels_tg_id (tg_id),
    UNIQUE KEY idx_channels_alias (alias)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS jobs (
    id                  BIGINT NOT NULL AUTO_INCREMENT,
    kind                VARCHAR(64) NOT NULL,
    payload             MEDIUMTEXT,
    state               VARCHAR(32) NOT NULL DEFAULT 'pending',
    progress            BIGINT NOT NULL DEFAULT 0,
    total               BIGINT NOT NULL DEFAULT 0,
    message             TEXT,
    post_id             BIGINT,
    created_at          VARCHAR(64) NOT NULL,
    updated_at          VARCHAR(64) NOT NULL,
    submitted_by        BIGINT,
    started_at          VARCHAR(64),
    finished_at         VARCHAR(64),
    -- MySQL-only: the SQLite schema enforces this with a partial UNIQUE index.
    watch_active_key    VARCHAR(255) GENERATED ALWAYS AS (
        CASE WHEN kind = 'watch_check' AND state IN ('pending', 'running')
             THEN LEFT(payload, 255) END
    ) VIRTUAL,
    PRIMARY KEY (id),
    KEY idx_jobs_state (state, created_at DESC),
    KEY idx_jobs_submitter (submitted_by),
    UNIQUE KEY idx_jobs_watch_active (watch_active_key),
    KEY idx_jobs_media_merge_post (post_id, id DESC),
    KEY idx_jobs_media_compression_post (post_id, id DESC),
    KEY idx_jobs_completed_import_post (post_id, id DESC)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS queue (
    id                          BIGINT NOT NULL AUTO_INCREMENT,
    post_id                     BIGINT NOT NULL,
    channel_id                  BIGINT NOT NULL,
    state                       VARCHAR(32) NOT NULL DEFAULT 'queued',
    priority                    BIGINT NOT NULL DEFAULT 0,
    pinned                      BIGINT NOT NULL DEFAULT 0,
    lease_token                 VARCHAR(128),
    lease_at                    VARCHAR(64),
    attempts                    BIGINT NOT NULL DEFAULT 0,
    last_error                  TEXT,
    sent_at                     VARCHAR(64),
    tg_message_ids              TEXT,
    added_at                    VARCHAR(64) NOT NULL,
    unconfirmed_alert_handled   BIGINT NOT NULL DEFAULT 0,
    delivery_target             VARCHAR(255),
    delivery_chat_id            BIGINT,
    delivery_username           VARCHAR(255),
    PRIMARY KEY (id),
    UNIQUE KEY uq_queue_post_channel (post_id, channel_id),
    KEY idx_queue_channel (channel_id, state, pinned DESC, priority DESC),
    KEY idx_queue_post (post_id),
    KEY idx_queue_unhandled_alert (id),
    KEY idx_queue_delivered_post (post_id),
    CONSTRAINT fk_queue_post FOREIGN KEY (post_id) REFERENCES posts (id) ON DELETE CASCADE,
    CONSTRAINT fk_queue_channel FOREIGN KEY (channel_id) REFERENCES channels (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS sends (
    id                  BIGINT NOT NULL AUTO_INCREMENT,
    channel_id          BIGINT NOT NULL,
    queue_id            BIGINT,
    post_id             BIGINT,
    sent_at             VARCHAR(64) NOT NULL,
    ok                  BIGINT NOT NULL,
    tg_message_ids      TEXT,
    caption             MEDIUMTEXT,
    error               TEXT,
    delivery_target     VARCHAR(255),
    delivery_chat_id    BIGINT,
    delivery_username   VARCHAR(255),
    PRIMARY KEY (id),
    KEY idx_sends_channel (channel_id, sent_at DESC),
    KEY idx_sends_post_delivered (post_id, channel_id, sent_at DESC),
    CONSTRAINT fk_sends_channel FOREIGN KEY (channel_id) REFERENCES channels (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS users (
    tg_id        BIGINT NOT NULL,
    username     VARCHAR(255),
    first_name   VARCHAR(255),
    role         VARCHAR(32) NOT NULL DEFAULT 'guest',
    perms        TEXT,
    note         TEXT,
    created_at   VARCHAR(64) NOT NULL,
    last_seen_at VARCHAR(64),
    PRIMARY KEY (tg_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS `usage` (
    tg_id BIGINT NOT NULL,
    day   VARCHAR(32) NOT NULL,
    kind  VARCHAR(64) NOT NULL,
    count BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (tg_id, day, kind)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS mirrors (
    post_id     BIGINT NOT NULL,
    sink        VARCHAR(64) NOT NULL,
    state       VARCHAR(32) NOT NULL DEFAULT 'pending',
    external_id TEXT,
    bytes       BIGINT NOT NULL DEFAULT 0,
    attempts    BIGINT NOT NULL DEFAULT 0,
    error       TEXT,
    updated_at  VARCHAR(64) NOT NULL,
    PRIMARY KEY (post_id, sink),
    KEY idx_mirrors_state (sink, state),
    CONSTRAINT fk_mirrors_post FOREIGN KEY (post_id) REFERENCES posts (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS post_tags (
    id      BIGINT NOT NULL AUTO_INCREMENT,
    post_id BIGINT NOT NULL,
    tag_id  BIGINT NOT NULL,
    origin  VARCHAR(32) NOT NULL DEFAULT 'source',
    PRIMARY KEY (id),
    UNIQUE KEY uq_post_tags (post_id, tag_id, origin),
    KEY idx_post_tags_tag (tag_id, post_id, origin),
    CONSTRAINT fk_post_tags_post FOREIGN KEY (post_id) REFERENCES posts (id) ON DELETE CASCADE,
    CONSTRAINT fk_post_tags_tag FOREIGN KEY (tag_id) REFERENCES tags (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS post_tag_removals (
    post_id BIGINT NOT NULL,
    tag_id  BIGINT NOT NULL,
    PRIMARY KEY (post_id, tag_id),
    CONSTRAINT fk_post_tag_removals_post FOREIGN KEY (post_id) REFERENCES posts (id) ON DELETE CASCADE,
    CONSTRAINT fk_post_tag_removals_tag FOREIGN KEY (tag_id) REFERENCES tags (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS watched_sources (
    id               BIGINT NOT NULL AUTO_INCREMENT,
    name             TEXT NOT NULL,
    url              VARCHAR(700) NOT NULL,
    initial_batch    BIGINT NOT NULL CHECK (initial_batch BETWEEN 1 AND 3000),
    checkpoint       VARCHAR(64),
    last_job_id      BIGINT,
    enabled          BIGINT NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    last_run_at      VARCHAR(64),
    pixiv_baselined  BIGINT NOT NULL DEFAULT 0 CHECK (pixiv_baselined IN (0, 1)),
    PRIMARY KEY (id),
    UNIQUE KEY uq_watched_sources_url (url),
    CONSTRAINT fk_watched_sources_job FOREIGN KEY (last_job_id) REFERENCES jobs (id) ON DELETE SET NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS watched_items (
    watch_id             BIGINT NOT NULL,
    source_id            VARCHAR(255) NOT NULL,
    url                  TEXT NOT NULL,
    published_at         VARCHAR(64) NOT NULL,
    handled              BIGINT NOT NULL DEFAULT 0,
    last_attempt_job_id  BIGINT,
    pixiv_missing_scans  BIGINT NOT NULL DEFAULT 0
        CHECK (pixiv_missing_scans BETWEEN 0 AND 2),
    PRIMARY KEY (watch_id, source_id),
    KEY idx_watched_items_pending (watch_id, last_attempt_job_id, published_at),
    CONSTRAINT fk_watched_items_watch FOREIGN KEY (watch_id) REFERENCES watched_sources (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS watched_pixiv_seen (
    watch_id  BIGINT NOT NULL,
    source_id VARCHAR(255) NOT NULL,
    PRIMARY KEY (watch_id, source_id),
    CONSTRAINT fk_watched_pixiv_seen_watch FOREIGN KEY (watch_id) REFERENCES watched_sources (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS image_fingerprints (
    blob_hash VARCHAR(128) NOT NULL,
    hash      BIGINT,
    aspect    DOUBLE,
    band0     BIGINT GENERATED ALWAYS AS (hash & 65535) VIRTUAL,
    band1     BIGINT GENERATED ALWAYS AS ((hash >> 16) & 65535) VIRTUAL,
    band2     BIGINT GENERATED ALWAYS AS ((hash >> 32) & 65535) VIRTUAL,
    band3     BIGINT GENERATED ALWAYS AS ((hash >> 48) & 65535) VIRTUAL,
    PRIMARY KEY (blob_hash),
    KEY idx_fingerprint_band0 (band0),
    KEY idx_fingerprint_band1 (band1),
    KEY idx_fingerprint_band2 (band2),
    KEY idx_fingerprint_band3 (band3),
    CONSTRAINT fk_fingerprints_blob FOREIGN KEY (blob_hash) REFERENCES blobs (hash) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS duplicate_matches (
    left_media_id  BIGINT NOT NULL,
    right_media_id BIGINT NOT NULL,
    left_post_id   BIGINT NOT NULL,
    right_post_id  BIGINT NOT NULL,
    distance       BIGINT NOT NULL,
    PRIMARY KEY (left_media_id, right_media_id),
    KEY idx_duplicate_matches_right_media (right_media_id),
    KEY idx_duplicate_matches_posts (left_post_id, right_post_id, distance),
    KEY idx_duplicate_matches_right_post (right_post_id),
    CONSTRAINT fk_duplicate_matches_left_media FOREIGN KEY (left_media_id) REFERENCES media (id) ON DELETE CASCADE,
    CONSTRAINT fk_duplicate_matches_right_media FOREIGN KEY (right_media_id) REFERENCES media (id) ON DELETE CASCADE,
    CONSTRAINT fk_duplicate_matches_left_post FOREIGN KEY (left_post_id) REFERENCES posts (id) ON DELETE CASCADE,
    CONSTRAINT fk_duplicate_matches_right_post FOREIGN KEY (right_post_id) REFERENCES posts (id) ON DELETE CASCADE,
    CONSTRAINT chk_duplicate_matches_order CHECK (left_post_id < right_post_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS duplicate_dismissals (
    left_post_id  BIGINT NOT NULL,
    right_post_id BIGINT NOT NULL,
    PRIMARY KEY (left_post_id, right_post_id),
    CONSTRAINT fk_duplicate_dismissals_left FOREIGN KEY (left_post_id) REFERENCES posts (id) ON DELETE CASCADE,
    CONSTRAINT fk_duplicate_dismissals_right FOREIGN KEY (right_post_id) REFERENCES posts (id) ON DELETE CASCADE,
    CONSTRAINT chk_duplicate_dismissals_order CHECK (left_post_id < right_post_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS duplicate_fingerprint_failures (
    blob_hash VARCHAR(128) NOT NULL,
    attempts  BIGINT NOT NULL CHECK (attempts >= 1),
    retry_at  BIGINT NOT NULL,
    PRIMARY KEY (blob_hash),
    CONSTRAINT fk_fingerprint_failures_blob FOREIGN KEY (blob_hash) REFERENCES blobs (hash) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS reputation_subjects (
    id             BIGINT NOT NULL AUTO_INCREMENT,
    reviewable     BIGINT NOT NULL CHECK (reviewable IN (0, 1)),
    verdict_points BIGINT,
    rediscovered   BIGINT NOT NULL DEFAULT 0 CHECK (rediscovered IN (0, 1)),
    PRIMARY KEY (id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS reputation_posts (
    post_id    BIGINT NOT NULL,
    subject_id BIGINT NOT NULL,
    PRIMARY KEY (post_id),
    KEY reputation_posts_subject (subject_id, post_id),
    CONSTRAINT fk_reputation_posts_post FOREIGN KEY (post_id) REFERENCES posts (id) ON DELETE CASCADE,
    CONSTRAINT fk_reputation_posts_subject FOREIGN KEY (subject_id) REFERENCES reputation_subjects (id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS reputation_keys (
    kind       VARCHAR(64) NOT NULL,
    identity   VARCHAR(255) NOT NULL,
    subject_id BIGINT NOT NULL,
    PRIMARY KEY (kind, identity),
    CONSTRAINT fk_reputation_keys_subject FOREIGN KEY (subject_id) REFERENCES reputation_subjects (id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS reputation_suggestions (
    id            BIGINT NOT NULL AUTO_INCREMENT,
    subject_id    BIGINT NOT NULL,
    user_id       BIGINT NOT NULL,
    review_member BIGINT NOT NULL CHECK (review_member IN (0, 1)),
    PRIMARY KEY (id),
    UNIQUE KEY uq_reputation_suggestions (subject_id, user_id),
    CONSTRAINT fk_reputation_suggestions_subject FOREIGN KEY (subject_id) REFERENCES reputation_subjects (id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS reputation_publications (
    id         BIGINT NOT NULL AUTO_INCREMENT,
    subject_id BIGINT NOT NULL,
    target     VARCHAR(255) NOT NULL,
    chat_id    BIGINT,
    username   VARCHAR(255),
    message_id BIGINT,
    PRIMARY KEY (id),
    KEY reputation_publications_subject (subject_id, id DESC),
    CONSTRAINT fk_reputation_publications_subject FOREIGN KEY (subject_id) REFERENCES reputation_subjects (id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS reputation_events (
    id                   BIGINT NOT NULL AUTO_INCREMENT,
    user_id              BIGINT NOT NULL,
    delta                BIGINT NOT NULL,
    balance              BIGINT NOT NULL,
    reason               TEXT NOT NULL,
    message_url          TEXT,
    notification_claimed BIGINT NOT NULL DEFAULT 0 CHECK (notification_claimed IN (0, 1)),
    PRIMARY KEY (id),
    KEY reputation_events_balance (user_id, id DESC),
    KEY reputation_events_pending (id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS post_tag_suggestion_batches (
    post_id     BIGINT NOT NULL,
    job_id      BIGINT NOT NULL,
    fingerprint VARCHAR(128),
    PRIMARY KEY (post_id),
    UNIQUE KEY uq_post_tag_suggestion_batches_job (job_id),
    CONSTRAINT fk_suggestion_batches_post FOREIGN KEY (post_id) REFERENCES posts (id) ON DELETE CASCADE,
    CONSTRAINT fk_suggestion_batches_job FOREIGN KEY (job_id) REFERENCES jobs (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS post_tag_suggestions (
    id               BIGINT NOT NULL AUTO_INCREMENT,
    job_id           BIGINT NOT NULL,
    kind             VARCHAR(32) NOT NULL CHECK (kind IN ('character', 'franchise')),
    tag              VARCHAR(255) NOT NULL,
    character_tag_id BIGINT,
    evidence         TEXT NOT NULL,
    wiki_title       VARCHAR(255),
    PRIMARY KEY (id),
    KEY idx_post_tag_suggestions_job (job_id, id),
    CONSTRAINT fk_post_tag_suggestions_job FOREIGN KEY (job_id)
        REFERENCES post_tag_suggestion_batches (job_id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS post_tag_suggestion_images (
    suggestion_id BIGINT NOT NULL,
    position      BIGINT NOT NULL CHECK (position > 0),
    PRIMARY KEY (suggestion_id, position),
    CONSTRAINT fk_post_tag_suggestion_images FOREIGN KEY (suggestion_id)
        REFERENCES post_tag_suggestions (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS tag_franchise_associations (
    character_tag_id BIGINT NOT NULL CHECK (character_tag_id > 0),
    origin           VARCHAR(32) NOT NULL CHECK (origin IN ('manual', 'starter', 'lookup')),
    franchise        VARCHAR(255),
    wiki_title       VARCHAR(255),
    checked_at       BIGINT,
    PRIMARY KEY (character_tag_id, origin),
    CONSTRAINT chk_tag_franchise_values CHECK (origin = 'lookup' OR franchise IS NOT NULL)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS tag_character_names (
    name             VARCHAR(255) NOT NULL,
    character_tag_id BIGINT CHECK (character_tag_id > 0),
    checked_at       BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (name)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS media_merge_sources (
    post_id     BIGINT NOT NULL,
    ordinal     BIGINT NOT NULL,
    blob_hash   VARCHAR(128) NOT NULL,
    mime        VARCHAR(128),
    width       BIGINT,
    height      BIGINT,
    is_video    BIGINT NOT NULL,
    poster_hash VARCHAR(128),
    `sensitive` BIGINT NOT NULL,
    meta_json   MEDIUMTEXT,
    PRIMARY KEY (post_id, ordinal),
    KEY idx_media_merge_source_hash (blob_hash),
    KEY idx_media_merge_source_poster (poster_hash),
    CONSTRAINT fk_media_merge_sources_post FOREIGN KEY (post_id) REFERENCES posts (id) ON DELETE CASCADE,
    CONSTRAINT fk_media_merge_sources_blob FOREIGN KEY (blob_hash) REFERENCES blobs (hash)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS media_merges (
    id             BIGINT NOT NULL AUTO_INCREMENT,
    post_id        BIGINT NOT NULL,
    first_ordinal  BIGINT NOT NULL CHECK (first_ordinal >= 0),
    last_ordinal   BIGINT NOT NULL,
    blob_hash      VARCHAR(128) NOT NULL,
    width          BIGINT NOT NULL,
    height         BIGINT NOT NULL,
    PRIMARY KEY (id),
    UNIQUE KEY uq_media_merges_post_first (post_id, first_ordinal),
    KEY idx_media_merges_blob (blob_hash),
    CONSTRAINT fk_media_merges_post FOREIGN KEY (post_id) REFERENCES posts (id) ON DELETE CASCADE,
    CONSTRAINT fk_media_merges_blob FOREIGN KEY (blob_hash) REFERENCES blobs (hash),
    CONSTRAINT chk_media_merges_ordinals CHECK (last_ordinal > first_ordinal)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS media_compressions (
    post_id       BIGINT NOT NULL,
    first_ordinal BIGINT NOT NULL CHECK (first_ordinal >= 0),
    blob_hash     VARCHAR(128) NOT NULL,
    width         BIGINT NOT NULL,
    height        BIGINT NOT NULL,
    poster_hash   VARCHAR(128),
    PRIMARY KEY (post_id, first_ordinal),
    KEY idx_media_compressions_blob (blob_hash),
    CONSTRAINT fk_media_compressions_post FOREIGN KEY (post_id) REFERENCES posts (id) ON DELETE CASCADE,
    CONSTRAINT fk_media_compressions_blob FOREIGN KEY (blob_hash) REFERENCES blobs (hash)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS media_merge_members (
    merge_id       BIGINT NOT NULL,
    source_ordinal BIGINT NOT NULL CHECK (source_ordinal >= 0),
    PRIMARY KEY (merge_id, source_ordinal),
    CONSTRAINT fk_media_merge_members_merge FOREIGN KEY (merge_id) REFERENCES media_merges (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS media_hidden_sources (
    post_id    BIGINT NOT NULL,
    blob_hash  VARCHAR(128) NOT NULL,
    occurrence BIGINT NOT NULL CHECK (occurrence >= 0),
    PRIMARY KEY (post_id, blob_hash, occurrence),
    CONSTRAINT fk_media_hidden_sources_post FOREIGN KEY (post_id) REFERENCES posts (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS media_gallery_order (
    post_id    BIGINT NOT NULL,
    position   BIGINT NOT NULL CHECK (position >= 0),
    blob_hash  VARCHAR(128) NOT NULL,
    occurrence BIGINT NOT NULL CHECK (occurrence >= 0),
    PRIMARY KEY (post_id, position),
    UNIQUE KEY uq_media_gallery_order_source (post_id, blob_hash, occurrence),
    CONSTRAINT fk_media_gallery_order_post FOREIGN KEY (post_id) REFERENCES posts (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS mirror_files (
    post_id     BIGINT NOT NULL,
    sink        VARCHAR(64) NOT NULL,
    role        VARCHAR(64) NOT NULL,
    blob_hash   VARCHAR(128) NOT NULL,
    object_key  VARCHAR(255) NOT NULL,
    bytes       BIGINT NOT NULL DEFAULT 0,
    archived_at VARCHAR(64),
    PRIMARY KEY (post_id, sink, role, blob_hash, object_key),
    KEY idx_mirror_files_blob (blob_hash),
    CONSTRAINT fk_mirror_files_post FOREIGN KEY (post_id) REFERENCES posts (id) ON DELETE CASCADE,
    CONSTRAINT fk_mirror_files_blob FOREIGN KEY (blob_hash) REFERENCES blobs (hash) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS recurring_media (
    blob_hash  VARCHAR(128) NOT NULL,
    author_id  BIGINT NOT NULL,
    created_at VARCHAR(64) NOT NULL,
    PRIMARY KEY (blob_hash, author_id),
    CONSTRAINT fk_recurring_media_blob FOREIGN KEY (blob_hash) REFERENCES blobs (hash) ON DELETE CASCADE,
    CONSTRAINT fk_recurring_media_author FOREIGN KEY (author_id) REFERENCES authors (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

-- The two views the query layer builds on. `pt.id` replaces SQLite's rowid,
-- MAX(CASE …) replaces MAX(boolean) so the same text works on every backend.
CREATE OR REPLACE VIEW visible_post_tag_links AS
SELECT pt.id AS position, pt.post_id, pt.tag_id, pt.origin
FROM post_tags pt
LEFT JOIN post_tag_removals r ON r.post_id = pt.post_id AND r.tag_id = pt.tag_id
WHERE pt.origin <> 'source' OR r.post_id IS NULL;

CREATE OR REPLACE VIEW active_post_tags AS
SELECT post_id, tag_id, MIN(position) AS position,
       MAX(CASE WHEN origin = 'source' THEN 1 ELSE 0 END) AS source,
       MAX(CASE WHEN origin = 'manual' THEN 1 ELSE 0 END) AS manual
FROM visible_post_tag_links
GROUP BY post_id, tag_id;
