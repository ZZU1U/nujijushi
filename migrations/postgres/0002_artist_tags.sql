CREATE TABLE artist_tags (
    author_id BIGINT NOT NULL REFERENCES authors (id) ON DELETE CASCADE,
    tag_id    BIGINT NOT NULL REFERENCES tags (id) ON DELETE CASCADE,
    PRIMARY KEY (author_id, tag_id)
);
CREATE INDEX idx_artist_tags_tag ON artist_tags (tag_id, author_id);

CREATE OR REPLACE VIEW visible_post_tag_links AS
SELECT pt.id AS position, pt.post_id, pt.tag_id, pt.origin
FROM post_tags pt
WHERE pt.origin <> 'source' OR NOT EXISTS (
    SELECT 1 FROM post_tag_removals r WHERE r.post_id = pt.post_id AND r.tag_id = pt.tag_id
)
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
