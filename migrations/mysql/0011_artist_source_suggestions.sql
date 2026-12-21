-- MySQL DDL cannot be retried after an interruption. The Rust runner adds the
-- authors.description column guarded by schema inspection; this table is
-- safe to recreate after a partial upgrade.
CREATE TABLE IF NOT EXISTS artist_source_suggestions (
    id         BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY,
    account_id BIGINT NOT NULL,
    url        VARCHAR(512) NOT NULL,
    source     VARCHAR(32) NOT NULL,
    origin     VARCHAR(16) NOT NULL DEFAULT 'source',
    state      VARCHAR(16) NOT NULL DEFAULT 'suggested',
    created_at VARCHAR(64) NOT NULL,
    UNIQUE KEY uq_artist_source_suggestion (account_id, url),
    KEY idx_artist_source_suggestions_account (account_id, state),
    CONSTRAINT fk_artist_source_suggestion_account FOREIGN KEY (account_id)
        REFERENCES authors (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;
