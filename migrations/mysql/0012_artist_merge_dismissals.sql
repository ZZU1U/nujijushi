CREATE TABLE IF NOT EXISTS artist_merge_dismissals (
    left_account_id  BIGINT NOT NULL,
    right_account_id BIGINT NOT NULL,
    created_at       VARCHAR(64) NOT NULL,
    PRIMARY KEY (left_account_id, right_account_id),
    CONSTRAINT fk_artist_merge_dismissal_left FOREIGN KEY (left_account_id)
        REFERENCES authors (id) ON DELETE CASCADE,
    CONSTRAINT fk_artist_merge_dismissal_right FOREIGN KEY (right_account_id)
        REFERENCES authors (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;
