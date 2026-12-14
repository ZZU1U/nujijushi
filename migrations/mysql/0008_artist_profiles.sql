-- The migration runner backfills group owners after this retryable DDL.
CREATE TABLE IF NOT EXISTS artist_group_owners (
    group_id  BIGINT PRIMARY KEY,
    author_id BIGINT NOT NULL,
    CONSTRAINT fk_artist_group_owner_group FOREIGN KEY (group_id) REFERENCES artist_groups (id) ON DELETE CASCADE,
    CONSTRAINT fk_artist_group_owner_author FOREIGN KEY (author_id) REFERENCES authors (id) ON DELETE CASCADE
) ENGINE=InnoDB;

CREATE TABLE IF NOT EXISTS artist_profiles (
    author_id       BIGINT PRIMARY KEY,
    name            TEXT,
    description     TEXT NOT NULL,
    main_account_id BIGINT,
    main_watch_id   BIGINT,
    CONSTRAINT fk_artist_profile_author FOREIGN KEY (author_id) REFERENCES authors (id) ON DELETE CASCADE,
    CONSTRAINT fk_artist_profile_account FOREIGN KEY (main_account_id) REFERENCES authors (id) ON DELETE SET NULL,
    CONSTRAINT fk_artist_profile_watch FOREIGN KEY (main_watch_id) REFERENCES watched_sources (id) ON DELETE SET NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE OR REPLACE VIEW artist_identities AS
SELECT a.id AS author_id, COALESCE(o.author_id, a.id) AS artist_id
FROM authors a
LEFT JOIN artist_group_members m ON m.author_id = a.id
LEFT JOIN artist_group_owners o ON o.group_id = m.group_id;

CREATE OR REPLACE VIEW artist_tag_links AS
SELECT a.id AS author_id, t.tag_id
FROM authors a
LEFT JOIN artist_group_members m ON m.author_id = a.id
LEFT JOIN artist_group_members peer ON peer.group_id = m.group_id
JOIN artist_tags t ON t.author_id = COALESCE(peer.author_id, a.id);

CREATE OR REPLACE VIEW visible_post_tag_links AS
SELECT pt.id AS position, pt.post_id, pt.tag_id, pt.origin
FROM post_tags pt
LEFT JOIN post_tag_removals r ON r.post_id = pt.post_id AND r.tag_id = pt.tag_id
WHERE pt.origin <> 'source' OR r.post_id IS NULL
UNION ALL
SELECT DISTINCT 9223372036854775807, p.id, a.tag_id, 'artist'
FROM posts p JOIN artist_tag_links a ON a.author_id = p.author_id;
