-- The group owner supplies the shared profile. Each account keeps its own
-- profile and tags so a link can be undone without losing previous edits.
CREATE TABLE artist_group_owners (
    group_id  INTEGER PRIMARY KEY REFERENCES artist_groups (id) ON DELETE CASCADE,
    author_id INTEGER NOT NULL REFERENCES authors (id) ON DELETE CASCADE
);

CREATE TABLE artist_profiles (
    author_id       INTEGER PRIMARY KEY REFERENCES authors (id) ON DELETE CASCADE,
    name            TEXT,
    description     TEXT NOT NULL,
    main_account_id INTEGER REFERENCES authors (id) ON DELETE SET NULL,
    main_watch_id   INTEGER REFERENCES watched_sources (id) ON DELETE SET NULL
);

CREATE VIEW artist_identities AS
SELECT a.id AS author_id, COALESCE(o.author_id, a.id) AS artist_id
FROM authors a
LEFT JOIN artist_group_members m ON m.author_id = a.id
LEFT JOIN artist_group_owners o ON o.group_id = m.group_id;

-- Keep this join unaggregated so reads can use the requesting account's
-- indexes. Several peers may supply the same tag; dedupe at the point of use.
CREATE VIEW artist_tag_links AS
SELECT a.id AS author_id, t.tag_id
FROM authors a
LEFT JOIN artist_group_members m ON m.author_id = a.id
LEFT JOIN artist_group_members peer ON peer.group_id = m.group_id
JOIN artist_tags t ON t.author_id = COALESCE(peer.author_id, a.id);

DROP VIEW visible_post_tag_links;
CREATE VIEW visible_post_tag_links AS
SELECT pt.rowid AS position, pt.post_id, pt.tag_id, pt.origin
FROM post_tags pt
WHERE pt.origin <> 'source' OR NOT EXISTS (
    SELECT 1 FROM post_tag_removals r WHERE r.post_id = pt.post_id AND r.tag_id = pt.tag_id
)
UNION ALL
SELECT DISTINCT 9223372036854775807, p.id, a.tag_id, 'artist'
FROM posts p JOIN artist_tag_links a ON a.author_id = p.author_id;
