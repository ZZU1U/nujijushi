-- Manually linked archive accounts. Attribution still belongs to each author.
CREATE TABLE artist_groups (
    id INTEGER PRIMARY KEY AUTOINCREMENT
);

CREATE TABLE artist_group_members (
    author_id INTEGER PRIMARY KEY REFERENCES authors (id) ON DELETE CASCADE,
    group_id  INTEGER NOT NULL REFERENCES artist_groups (id) ON DELETE CASCADE
);
CREATE INDEX idx_artist_group_members_group ON artist_group_members (group_id, author_id);

CREATE TABLE artist_group_lock (
    id       INTEGER PRIMARY KEY CHECK (id = 1),
    revision INTEGER NOT NULL DEFAULT 0 CHECK (revision IN (0, 1))
);
INSERT INTO artist_group_lock (id) VALUES (1);

CREATE INDEX idx_source_posts_author ON source_posts (source, author_source_id, id);
