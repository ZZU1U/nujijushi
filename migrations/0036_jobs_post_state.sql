-- Reclamation probes for an active job by post, not by submission time.
CREATE INDEX idx_jobs_post_state ON jobs (post_id, state);
