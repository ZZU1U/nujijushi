-- Visual duplicate checks switched from dHash to pHash. Fingerprints from the
-- two algorithms are not comparable: discard the derived index and let the
-- duplicate worker rebuild it. Exact matches use blob hashes live, and
-- dismissals, recurring-media rules, posts and media stay untouched.
DELETE FROM duplicate_matches;
DELETE FROM image_fingerprints;
DELETE FROM duplicate_fingerprint_failures;
UPDATE media SET duplicate_indexed = 0 WHERE duplicate_indexed <> 0;
