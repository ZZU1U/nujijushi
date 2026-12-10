-- MySQL DDL commits implicitly. These tables can be retried after interruption;
-- the source index is added under the schema lock by the Rust upgrader.
CREATE TABLE IF NOT EXISTS artist_groups (
    id BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY
) ENGINE=InnoDB;

CREATE TABLE IF NOT EXISTS artist_group_members (
    author_id BIGINT PRIMARY KEY,
    group_id  BIGINT NOT NULL,
    KEY idx_artist_group_members_group (group_id, author_id),
    CONSTRAINT fk_artist_group_member_author FOREIGN KEY (author_id) REFERENCES authors (id) ON DELETE CASCADE,
    CONSTRAINT fk_artist_group_member_group FOREIGN KEY (group_id) REFERENCES artist_groups (id) ON DELETE CASCADE
) ENGINE=InnoDB;

CREATE TABLE IF NOT EXISTS artist_group_lock (
    id       BIGINT PRIMARY KEY CHECK (id = 1),
    revision BIGINT NOT NULL DEFAULT 0 CHECK (revision IN (0, 1))
) ENGINE=InnoDB;
INSERT IGNORE INTO artist_group_lock (id) VALUES (1);
