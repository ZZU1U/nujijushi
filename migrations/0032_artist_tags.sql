CREATE TABLE artist_tags (
    author_id INTEGER NOT NULL REFERENCES authors (id) ON DELETE CASCADE,
    tag_id INTEGER NOT NULL REFERENCES tags (id) ON DELETE CASCADE,
    PRIMARY KEY (author_id, tag_id)
);
CREATE INDEX idx_artist_tags_tag ON artist_tags (tag_id, author_id);

-- Convert existing explicit spellings to the reserved tag without losing
-- manual assignments or turning a previously suppressed source tag back on.
CREATE TEMP TABLE ai_pixiv_posts AS
SELECT id FROM posts WHERE source = 'pixiv' AND CASE WHEN json_valid(raw_json) THEN
    json_extract(raw_json, '$.aiType') IN (2, '2') OR
    json_extract(raw_json, '$.illust_ai_type') IN (2, '2') OR
    json_extract(raw_json, '$.ai_type') IN (2, '2')
ELSE 0 END;

INSERT OR IGNORE INTO tags (name, display)
SELECT 'ai_generated', 'ai_generated' WHERE EXISTS (SELECT 1 FROM ai_pixiv_posts) OR EXISTS (
    SELECT 1 FROM tags WHERE name IN ('aigenerated', 'ai_generated_art', 'ai生成', 'ai生成作品')
);
CREATE TEMP TABLE ai_tag_ids AS
SELECT id FROM tags WHERE name IN ('ai_generated', 'aigenerated', 'ai_generated_art', 'ai生成', 'ai生成作品');

-- If another spelling is still visible, keep the canonical source tag visible.
-- Evaluate against the original removal state before copying old links.
DELETE FROM post_tag_removals
WHERE tag_id = (SELECT id FROM tags WHERE name = 'ai_generated') AND post_id IN (
    SELECT pt.post_id FROM visible_post_tag_links pt JOIN ai_tag_ids ai ON ai.id = pt.tag_id
    WHERE pt.origin = 'source' AND pt.tag_id <> (SELECT id FROM tags WHERE name = 'ai_generated')
);

INSERT OR IGNORE INTO post_tag_removals (post_id, tag_id)
SELECT r.post_id, (SELECT id FROM tags WHERE name = 'ai_generated')
FROM post_tag_removals r JOIN ai_tag_ids ai ON ai.id = r.tag_id
WHERE NOT EXISTS (
    SELECT 1 FROM visible_post_tag_links pt JOIN ai_tag_ids v ON v.id = pt.tag_id
    WHERE pt.post_id = r.post_id AND pt.origin = 'source'
);

INSERT OR IGNORE INTO post_tags (post_id, tag_id, origin)
SELECT pt.post_id, (SELECT id FROM tags WHERE name = 'ai_generated'), pt.origin
FROM post_tags pt JOIN ai_tag_ids ai ON ai.id = pt.tag_id;

-- Reuse an explicit Pixiv flag when an older import retained the metadata.
INSERT OR IGNORE INTO post_tags (post_id, tag_id, origin)
SELECT id, (SELECT id FROM tags WHERE name = 'ai_generated'), 'source'
FROM ai_pixiv_posts;
DROP TABLE ai_pixiv_posts;

DELETE FROM post_tags WHERE tag_id IN (
    SELECT ai.id FROM ai_tag_ids ai JOIN tags t ON t.id = ai.id WHERE t.name <> 'ai_generated'
);
DELETE FROM post_tag_removals WHERE tag_id IN (
    SELECT ai.id FROM ai_tag_ids ai JOIN tags t ON t.id = ai.id WHERE t.name <> 'ai_generated'
);
DROP TABLE ai_tag_ids;

INSERT OR IGNORE INTO tag_rules (tag, action, note)
SELECT 'ai_generated', action, note FROM tag_rules
WHERE tag IN ('aigenerated', 'ai_generated_art', 'ai生成', 'ai生成作品')
ORDER BY action = 'block' DESC, tag;
UPDATE tag_rules SET action = 'block' WHERE tag = 'ai_generated' AND EXISTS (
    SELECT 1 FROM tag_rules WHERE tag IN ('aigenerated', 'ai_generated_art', 'ai生成', 'ai生成作品')
    AND action = 'block'
);
DELETE FROM tag_rules WHERE tag IN ('aigenerated', 'ai_generated_art', 'ai生成', 'ai生成作品');

DROP VIEW active_post_tags;
DROP VIEW visible_post_tag_links;

-- Resolve artist tags at read time: no rewriting or copying across an artist's
-- posts. Direct source/manual tags keep their original ordering.
CREATE VIEW visible_post_tag_links AS
SELECT pt.rowid AS position, pt.post_id, pt.tag_id, pt.origin
FROM post_tags pt
WHERE pt.origin <> 'source' OR NOT EXISTS (
    SELECT 1 FROM post_tag_removals r WHERE r.post_id = pt.post_id AND r.tag_id = pt.tag_id
)
UNION ALL
SELECT 9223372036854775807, p.id, at.tag_id, 'artist'
FROM posts p JOIN artist_tags at ON at.author_id = p.author_id;

CREATE VIEW active_post_tags AS
SELECT post_id, tag_id, MIN(position) AS position, MAX(origin = 'source') AS source,
       MAX(origin = 'manual') AS manual, MAX(origin = 'artist') AS artist
FROM visible_post_tag_links
GROUP BY post_id, tag_id;
