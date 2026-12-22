CREATE TABLE admin_principals (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    label        TEXT NOT NULL,
    token_hash   TEXT NOT NULL UNIQUE,
    permissions  TEXT NOT NULL DEFAULT '',
    created_at   TEXT NOT NULL,
    disabled_at  TEXT,
    last_used_at TEXT
);

CREATE TABLE admin_sessions (
    session_hash TEXT PRIMARY KEY,
    principal_id INTEGER NOT NULL REFERENCES admin_principals (id) ON DELETE CASCADE,
    csrf         TEXT NOT NULL,
    created_at   TEXT NOT NULL,
    expires_at   TEXT NOT NULL
);
CREATE INDEX idx_admin_sessions_principal ON admin_sessions (principal_id);
