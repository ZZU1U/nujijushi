-- MySQL commits DDL before recording the schema version. The migration runner
-- executes this script only if the index is absent, under its schema lock.
CREATE INDEX idx_jobs_post_state ON jobs (post_id, state);
