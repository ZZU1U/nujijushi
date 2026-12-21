-- Public source bios become a stored account attribute, and profile links
-- found in descriptions wait here until an operator activates them.
ALTER TABLE authors ADD COLUMN description TEXT;

CREATE TABLE artist_source_suggestions (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL REFERENCES authors (id) ON DELETE CASCADE,
    url        TEXT NOT NULL,
    source     TEXT NOT NULL,
    origin     TEXT NOT NULL DEFAULT 'source' CHECK (origin IN ('source', 'profile')),
    state      TEXT NOT NULL DEFAULT 'suggested' CHECK (state IN ('suggested', 'dismissed')),
    created_at TEXT NOT NULL,
    UNIQUE (account_id, url)
);
CREATE INDEX idx_artist_source_suggestions_account
    ON artist_source_suggestions (account_id, state);
