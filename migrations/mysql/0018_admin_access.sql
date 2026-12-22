CREATE TABLE IF NOT EXISTS admin_principals (
    id           BIGINT NOT NULL AUTO_INCREMENT,
    label        VARCHAR(255) NOT NULL,
    token_hash   VARCHAR(128) NOT NULL,
    permissions  VARCHAR(1024) NOT NULL DEFAULT '',
    created_at   VARCHAR(64) NOT NULL,
    disabled_at  VARCHAR(64),
    last_used_at VARCHAR(64),
    PRIMARY KEY (id),
    UNIQUE KEY uq_admin_principals_token_hash (token_hash)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS admin_sessions (
    session_hash VARCHAR(128) NOT NULL,
    principal_id BIGINT NOT NULL,
    csrf         VARCHAR(128) NOT NULL,
    created_at   VARCHAR(64) NOT NULL,
    expires_at   VARCHAR(64) NOT NULL,
    PRIMARY KEY (session_hash),
    KEY idx_admin_sessions_principal (principal_id),
    CONSTRAINT fk_admin_sessions_principal FOREIGN KEY (principal_id)
        REFERENCES admin_principals (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;
