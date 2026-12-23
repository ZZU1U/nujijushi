-- Learned approval-model attempts and the currently promoted validated model.
-- Every retrain appends an attempt; at most one row has active = 1.
CREATE TABLE approval_models (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    version             TEXT NOT NULL,
    active              INTEGER NOT NULL DEFAULT 0 CHECK (active IN (0, 1)),
    status              TEXT NOT NULL CHECK (status IN ('promoted', 'fallback', 'insufficient_history')),
    decision            TEXT NOT NULL CHECK (decision IN ('promoted', 'rejected', 'insufficient_history')),
    fallback_reason     TEXT,
    trained_at          TEXT NOT NULL,
    feature_version     TEXT NOT NULL,
    fingerprint         TEXT NOT NULL,
    weights             TEXT NOT NULL,
    labeled_approved    INTEGER NOT NULL DEFAULT 0,
    labeled_rejected    INTEGER NOT NULL DEFAULT 0,
    training_approved   INTEGER NOT NULL DEFAULT 0,
    training_rejected   INTEGER NOT NULL DEFAULT 0,
    validation_approved INTEGER NOT NULL DEFAULT 0,
    validation_rejected INTEGER NOT NULL DEFAULT 0,
    model_log_loss      REAL,
    model_auc           REAL,
    model_brier         REAL,
    heuristic_log_loss  REAL,
    heuristic_auc       REAL,
    heuristic_brier     REAL
);
CREATE INDEX idx_approval_models_active ON approval_models (active, id DESC);
