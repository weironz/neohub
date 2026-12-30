-- NeoHub initial schema for PostgreSQL 15+
-- 12 core tables aligned with docs/03-database-dual-backend.md

-- 1. Users
CREATE TABLE IF NOT EXISTS users (
    id              UUID PRIMARY KEY,
    username        TEXT NOT NULL UNIQUE,
    email           TEXT UNIQUE,
    password_hash   TEXT NOT NULL,
    is_sys_admin    BOOLEAN NOT NULL DEFAULT FALSE,
    is_active       BOOLEAN NOT NULL DEFAULT TRUE,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- 2. Scoped API access tokens (plaintext never stored)
CREATE TABLE IF NOT EXISTS access_tokens (
    id              UUID PRIMARY KEY,
    user_id         UUID REFERENCES users(id) ON DELETE CASCADE,
    name            TEXT NOT NULL,
    token_prefix    TEXT NOT NULL,
    token_sha256    TEXT NOT NULL UNIQUE,
    scopes          JSONB NOT NULL DEFAULT '{}'::jsonb,
    expires_at      TIMESTAMPTZ,
    last_used_at    TIMESTAMPTZ,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_access_tokens_user_id ON access_tokens(user_id);

-- 3. Projects / namespaces
CREATE TABLE IF NOT EXISTS projects (
    id                  UUID PRIMARY KEY,
    name                TEXT NOT NULL UNIQUE,
    display_name        TEXT NOT NULL,
    visibility          TEXT NOT NULL DEFAULT 'public'
                        CHECK (visibility IN ('public', 'private')),
    kind                TEXT NOT NULL DEFAULT 'proxy'
                        CHECK (kind IN ('proxy', 'hosted')),
    quota_limit_bytes   BIGINT,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_projects_name_lower ON projects (LOWER(name));

-- 4. Project members RBAC
CREATE TABLE IF NOT EXISTS project_members (
    project_id      UUID NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    user_id         UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    role            TEXT NOT NULL
                    CHECK (role IN ('owner', 'admin', 'maintainer', 'developer', 'viewer', 'guest')),
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (project_id, user_id)
);
CREATE INDEX IF NOT EXISTS idx_project_members_user_id ON project_members(user_id);

-- 5. Upstream registry sources
CREATE TABLE IF NOT EXISTS upstreams (
    id                  UUID PRIMARY KEY,
    name                TEXT NOT NULL UNIQUE,
    kind                TEXT NOT NULL CHECK (kind IN ('huggingface', 'modelscope', 'neohub')),
    endpoint_url        TEXT NOT NULL,
    auth_token_enc      TEXT,
    priority            INTEGER NOT NULL DEFAULT 100,
    is_enabled          BOOLEAN NOT NULL DEFAULT TRUE,
    health_status       TEXT NOT NULL DEFAULT 'healthy'
                        CHECK (health_status IN ('healthy', 'degraded', 'down')),
    concurrency_limit   INTEGER NOT NULL DEFAULT 16,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- 6. Model / dataset / space repositories
CREATE TABLE IF NOT EXISTS repositories (
    id                  UUID PRIMARY KEY,
    project_id          UUID NOT NULL REFERENCES projects(id) ON DELETE RESTRICT,
    name                TEXT NOT NULL,
    repo_type           TEXT NOT NULL DEFAULT 'model'
                        CHECK (repo_type IN ('model', 'dataset', 'space')),
    sync_mode           TEXT NOT NULL DEFAULT 'proxy_cache'
                        CHECK (sync_mode IN ('proxy_cache', 'hosted', 'mirror')),
    upstream_id         UUID REFERENCES upstreams(id) ON DELETE SET NULL,
    upstream_repo_path  TEXT,
    default_branch      TEXT NOT NULL DEFAULT 'main',
    description         TEXT,
    model_meta          JSONB NOT NULL DEFAULT '{}'::jsonb,
    total_size_bytes    BIGINT NOT NULL DEFAULT 0,
    download_count      BIGINT NOT NULL DEFAULT 0,
    is_pinned           BOOLEAN NOT NULL DEFAULT FALSE,
    is_private          BOOLEAN NOT NULL DEFAULT FALSE,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (project_id, repo_type, name)
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_repos_lookup
    ON repositories (project_id, repo_type, LOWER(name));
CREATE INDEX IF NOT EXISTS idx_repos_model_meta_gin
    ON repositories USING GIN (model_meta);

-- 7. Revisions (branches, tags, or 40-char commit SHAs)
CREATE TABLE IF NOT EXISTS revisions (
    id                  UUID PRIMARY KEY,
    repository_id       UUID NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
    ref_name            TEXT NOT NULL,
    commit_oid          TEXT NOT NULL,
    parent_commit_oid   TEXT,
    commit_message      TEXT,
    author_name         TEXT,
    is_complete         BOOLEAN NOT NULL DEFAULT FALSE,
    upstream_synced_at  TIMESTAMPTZ,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (repository_id, ref_name)
);
CREATE INDEX IF NOT EXISTS idx_revisions_repo_commit ON revisions (repository_id, commit_oid);

-- 8. Global CAS physical blobs (keyed by 64-char lowercase hex SHA-256)
CREATE TABLE IF NOT EXISTS blobs (
    sha256              TEXT PRIMARY KEY CHECK (LENGTH(sha256) = 64),
    size_bytes          BIGINT NOT NULL CHECK (size_bytes >= 0),
    storage_state       TEXT NOT NULL DEFAULT 'downloading'
                        CHECK (storage_state IN ('downloading', 'ready', 'failed', 'evicted')),
    chunk_size_bytes    INTEGER NOT NULL DEFAULT 16777216,
    total_chunks        INTEGER NOT NULL DEFAULT 1,
    completed_chunks    INTEGER NOT NULL DEFAULT 0,
    ref_count           BIGINT NOT NULL DEFAULT 0,
    pin_count           BIGINT NOT NULL DEFAULT 0,
    content_media_type  TEXT,
    owner_instance_id   TEXT,
    lease_expires_at    TIMESTAMPTZ,
    last_accessed_at    TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_blobs_lru_gc ON blobs (last_accessed_at ASC)
    WHERE storage_state = 'ready' AND pin_count = 0;

-- 9. Revision file tree entries
CREATE TABLE IF NOT EXISTS tree_entries (
    id                  UUID PRIMARY KEY,
    revision_id         UUID NOT NULL REFERENCES revisions(id) ON DELETE CASCADE,
    file_path           TEXT NOT NULL,
    size_bytes          BIGINT NOT NULL,
    blob_sha256         TEXT NOT NULL REFERENCES blobs(sha256) ON DELETE RESTRICT,
    is_lfs              BOOLEAN NOT NULL DEFAULT FALSE,
    upstream_etag       TEXT,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (revision_id, file_path)
);
CREATE INDEX IF NOT EXISTS idx_tree_entries_blob ON tree_entries (blob_sha256);

-- 10. Per-chunk state for crash-resumable 16 MiB downloads
CREATE TABLE IF NOT EXISTS blob_chunks (
    blob_sha256         TEXT NOT NULL REFERENCES blobs(sha256) ON DELETE CASCADE,
    chunk_index         INTEGER NOT NULL CHECK (chunk_index >= 0),
    offset_bytes        BIGINT NOT NULL,
    length_bytes        INTEGER NOT NULL,
    blake3_hex          TEXT,
    completed_at        TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (blob_sha256, chunk_index)
);

-- 11. Redis-less durable async job queue
CREATE TABLE IF NOT EXISTS sync_jobs (
    id                  UUID PRIMARY KEY,
    job_type            TEXT NOT NULL
                        CHECK (job_type IN ('prewarm', 'replicate_pull', 'replicate_push', 'bundle_import', 'gc')),
    repository_id       UUID REFERENCES repositories(id) ON DELETE CASCADE,
    target_revision     TEXT,
    payload             JSONB NOT NULL DEFAULT '{}'::jsonb,
    status              TEXT NOT NULL DEFAULT 'pending'
                        CHECK (status IN ('pending', 'running', 'succeeded', 'failed', 'cancelled')),
    priority            INTEGER NOT NULL DEFAULT 0,
    progress_bytes      BIGINT NOT NULL DEFAULT 0,
    total_bytes         BIGINT NOT NULL DEFAULT 0,
    worker_id           TEXT,
    attempts            INTEGER NOT NULL DEFAULT 0,
    max_attempts        INTEGER NOT NULL DEFAULT 5,
    next_run_at         TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    started_at          TIMESTAMPTZ,
    heartbeat_at        TIMESTAMPTZ,
    finished_at         TIMESTAMPTZ,
    last_error          TEXT,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_sync_jobs_claim
    ON sync_jobs (status, next_run_at, priority DESC, created_at ASC);
CREATE INDEX IF NOT EXISTS idx_sync_jobs_repo
    ON sync_jobs (repository_id, created_at DESC);

-- 12. Enterprise audit events
CREATE TABLE IF NOT EXISTS audit_events (
    id                  UUID PRIMARY KEY,
    actor_user_id       UUID REFERENCES users(id) ON DELETE SET NULL,
    actor_token_prefix  TEXT,
    client_ip           TEXT,
    action              TEXT NOT NULL,
    project_name        TEXT,
    repo_name           TEXT,
    revision_ref        TEXT,
    bytes_transferred   BIGINT NOT NULL DEFAULT 0,
    cache_hit_mode      TEXT,
    status_code         INTEGER NOT NULL,
    duration_ms         BIGINT NOT NULL DEFAULT 0,
    detail              JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_audit_events_created_at ON audit_events (created_at DESC);
CREATE INDEX IF NOT EXISTS idx_audit_events_repo
    ON audit_events (project_name, repo_name, created_at DESC);
