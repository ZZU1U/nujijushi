-- A restored post keeps its local files for a while, so the retention sweep
-- does not undo the restore on its next pass.
ALTER TABLE posts ADD COLUMN keep_local_until TEXT;
