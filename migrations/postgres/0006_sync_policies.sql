-- Declarative remote sync rules (pull/push) aligned with MatrixHub sync policies.
CREATE TABLE IF NOT EXISTS sync_policies (
    id                  UUID PRIMARY KEY,
    name                TEXT NOT NULL UNIQUE,
    description         TEXT,
    policy_type         TEXT NOT NULL DEFAULT 'pull' CHECK (policy_type IN ('pull', 'push')),
    trigger_type        TEXT NOT NULL DEFAULT 'manual' CHECK (trigger_type IN ('manual', 'scheduled')),
    cron_expr           TEXT,
    source_registry_id  UUID REFERENCES upstreams(id) ON DELETE SET NULL,
    target_project_name TEXT,
    target_registry_id  UUID REFERENCES upstreams(id) ON DELETE SET NULL,
    resource_name       TEXT,
    resource_types      TEXT NOT NULL DEFAULT '["model","dataset"]',
    bandwidth_kbps      INTEGER NOT NULL DEFAULT -1,
    is_overwrite        BOOLEAN NOT NULL DEFAULT FALSE,
    is_disabled         BOOLEAN NOT NULL DEFAULT FALSE,
    last_run_at         TIMESTAMPTZ,
    last_status         TEXT,
    last_message        TEXT,
    created_at          TIMESTAMPTZ NOT NULL,
    updated_at          TIMESTAMPTZ NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_sync_policies_disabled_trigger ON sync_policies(is_disabled, trigger_type);
