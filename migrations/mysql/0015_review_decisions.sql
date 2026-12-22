-- Safe to retry after a committed DDL: the table is created only if missing and
-- existing verdicts are backfilled once by the Rust upgrade step.
CREATE TABLE IF NOT EXISTS post_review_decisions (
    id         BIGINT NOT NULL AUTO_INCREMENT,
    post_id    BIGINT NOT NULL,
    decision   VARCHAR(32) NOT NULL CHECK (decision IN ('approved', 'rejected')),
    actor      TEXT,
    origin     VARCHAR(32) NOT NULL DEFAULT 'manual',
    created_at VARCHAR(64) NOT NULL,
    PRIMARY KEY (id),
    KEY idx_post_review_decisions_post (post_id, created_at),
    CONSTRAINT fk_post_review_decisions_post FOREIGN KEY (post_id)
        REFERENCES posts (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;
