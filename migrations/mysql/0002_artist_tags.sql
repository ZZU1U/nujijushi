CREATE TABLE IF NOT EXISTS artist_tags (
    author_id BIGINT NOT NULL,
    tag_id    BIGINT NOT NULL,
    PRIMARY KEY (author_id, tag_id),
    KEY idx_artist_tags_tag (tag_id, author_id),
    CONSTRAINT fk_artist_tags_author FOREIGN KEY (author_id) REFERENCES authors (id) ON DELETE CASCADE,
    CONSTRAINT fk_artist_tags_tag FOREIGN KEY (tag_id) REFERENCES tags (id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE OR REPLACE VIEW visible_post_tag_links AS
SELECT pt.id AS position, pt.post_id, pt.tag_id, pt.origin
FROM post_tags pt
LEFT JOIN post_tag_removals r ON r.post_id = pt.post_id AND r.tag_id = pt.tag_id
WHERE pt.origin <> 'source' OR r.post_id IS NULL
UNION ALL
SELECT 9223372036854775807, p.id, a.tag_id, 'artist'
FROM posts p JOIN artist_tags a ON a.author_id = p.author_id;

CREATE OR REPLACE VIEW active_post_tags AS
SELECT post_id, tag_id, MIN(position) AS position,
       MAX(CASE WHEN origin = 'source' THEN 1 ELSE 0 END) AS source,
       MAX(CASE WHEN origin = 'manual' THEN 1 ELSE 0 END) AS manual,
       MAX(CASE WHEN origin = 'artist' THEN 1 ELSE 0 END) AS artist
FROM visible_post_tag_links
GROUP BY post_id, tag_id;
