-- NeoHub initial schema for SQLite 3 (WAL mode)
-- 12 core tables aligned with migrations/postgres/0001_initial_schema.sql
-- Type mapping: UUID -> TEXT, TIMESTAMPTZ -> TEXT (fixed millis RFC3339 UTC),
--               JSONB -> TEXT CHECK (json_valid(...)), BOOLEAN -> INTEGER CHECK (IN (0, 1))

-- 1. Users
CREATE TABLE IF NOT EXISTS users (
    id              TEXT PRIMARY KEY,
    username        TEXT NOT NULL UNIQUE,
    email           TEXT UNIQUE,
    password_hash   TEXT NOT NULL,
    is_sys_admin    INTEGER NOT NULL DEFAULT 0 CHECK (is_sys_admin IN (0, 1)),
    is_active       INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL
);

-- 2. Scoped API access tokens (plaintext never stored)
CREATE TABLE IF NOT EXISTS access_tokens (
    id              TEXT PRIMARY KEY,
    user_id         TEXT REFERENCES users(id) ON DELETE CASCADE,
    name            TEXT NOT NULL,
    token_prefix    TEXT NOT NULL,
    token_sha256    TEXT NOT NULL UNIQUE,
    scopes          TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(scopes)),
    expires_at      TEXT,
    last_used_at    TEXT,
    created_at      TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_access_tokens_user_id ON access_tokens(user_id);

-- 3. Projects / namespaces
CREATE TABLE IF NOT EXISTS projects (
    id                  TEXT PRIMARY KEY,
    name                TEXT NOT NULL UNIQUE,
    display_name        TEXT NOT NULL,
    visibility          TEXT NOT NULL DEFAULT 'public'
                        CHECK (visibility IN ('public', 'private')),
    kind                TEXT NOT NULL DEFAULT 'proxy'
                        CHECK (kind IN ('proxy', 'hosted')),
    quota_limit_bytes   INTEGER,
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_projects_name_lower ON projects (LOWER(name));

-- 4. Project members RBAC
CREATE TABLE IF NOT EXISTS project_members (
    project_id      TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    user_id         TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    role            TEXT NOT NULL
                    CHECK (role IN ('owner', 'admin', 'maintainer', 'developer', 'viewer', 'guest')),
    created_at      TEXT NOT NULL,
    PRIMARY KEY (project_id, user_id)
);
CREATE INDEX IF NOT EXISTS idx_project_members_user_id ON project_members(user_id);

-- 5. Upstream registry sources
CREATE TABLE IF NOT EXISTS upstreams (
    id                  TEXT PRIMARY KEY,
    name                TEXT NOT NULL UNIQUE,
    kind                TEXT NOT NULL CHECK (kind IN ('huggingface', 'modelscope', 'neohub')),
    endpoint_url        TEXT NOT NULL,
    auth_token_enc      TEXT,
    priority            INTEGER NOT NULL DEFAULT 100,
    is_enabled          INTEGER NOT NULL DEFAULT 1 CHECK (is_enabled IN (0, 1)),
    health_status       TEXT NOT NULL DEFAULT 'healthy'
                        CHECK (health_status IN ('healthy', 'degraded', 'down')),
    concurrency_limit   INTEGER NOT NULL DEFAULT 16,
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL
);

-- 6. Model / dataset / space repositories
CREATE TABLE IF NOT EXISTS repositories (
    id                  TEXT PRIMARY KEY,
    project_id          TEXT NOT NULL REFERENCES projects(id) ON DELETE RESTRICT,
    name                TEXT NOT NULL,
    repo_type           TEXT NOT NULL DEFAULT 'model'
                        CHECK (repo_type IN ('model', 'dataset', 'space')),
    sync_mode           TEXT NOT NULL DEFAULT 'proxy_cache'
                        CHECK (sync_mode IN ('proxy_cache', 'hosted', 'mirror')),
    upstream_id         TEXT REFERENCES upstreams(id) ON DELETE SET NULL,
    upstream_repo_path  TEXT,
    default_branch      TEXT NOT NULL DEFAULT 'main',
    description         TEXT,
    model_meta          TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(model_meta)),
    total_size_bytes    INTEGER NOT NULL DEFAULT 0,
    download_count      INTEGER NOT NULL DEFAULT 0,
    is_pinned           INTEGER NOT NULL DEFAULT 0 CHECK (is_pinned IN (0, 1)),
    is_private          INTEGER NOT NULL DEFAULT 0 CHECK (is_private IN (0, 1)),
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL,
    UNIQUE (project_id, repo_type, name)
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_repos_lookup
    ON repositories (project_id, repo_type, LOWER(name));

-- 7. Revisions (branches, tags, or 40-char commit SHAs)
CREATE TABLE IF NOT EXISTS revisions (
    id                  TEXT PRIMARY KEY,
    repository_id       TEXT NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
    ref_name            TEXT NOT NULL,
    commit_oid          TEXT NOT NULL,
    parent_commit_oid   TEXT,
    commit_message      TEXT,
    author_name         TEXT,
    is_complete         INTEGER NOT NULL DEFAULT 0 CHECK (is_complete IN (0, 1)),
    upstream_synced_at  TEXT,
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL,
    UNIQUE (repository_id, ref_name)
);
CREATE INDEX IF NOT EXISTS idx_revisions_repo_commit ON revisions (repository_id, commit_oid);

-- 8. Global CAS physical blobs (keyed by 64-char lowercase hex SHA-256)
CREATE TABLE IF NOT EXISTS blobs (
    sha256              TEXT PRIMARY KEY CHECK (LENGTH(sha256) = 64),
    size_bytes          INTEGER NOT NULL CHECK (size_bytes >= 0),
    storage_state       TEXT NOT NULL DEFAULT 'downloading'
                        CHECK (storage_state IN ('downloading', 'ready', 'failed', 'evicted')),
    chunk_size_bytes    INTEGER NOT NULL DEFAULT 16777216,
    total_chunks        INTEGER NOT NULL DEFAULT 1,
    completed_chunks    INTEGER NOT NULL DEFAULT 0,
    ref_count           INTEGER NOT NULL DEFAULT 0,
    pin_count           INTEGER NOT NULL DEFAULT 0,
    content_media_type  TEXT,
    owner_instance_id   TEXT,
    lease_expires_at    TEXT,
    last_accessed_at    TEXT NOT NULL,
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_blobs_lru_gc ON blobs (last_accessed_at ASC)
    WHERE storage_state = 'ready' AND pin_count = 0;

-- 9. Revision file tree entries
CREATE TABLE IF NOT EXISTS tree_entries (
    id                  TEXT PRIMARY KEY,
    revision_id         TEXT NOT NULL REFERENCES revisions(id) ON DELETE CASCADE,
    file_path           TEXT NOT NULL,
    size_bytes          INTEGER NOT NULL,
    blob_sha256         TEXT NOT NULL REFERENCES blobs(sha256) ON DELETE RESTRICT,
    is_lfs              INTEGER NOT NULL DEFAULT 0 CHECK (is_lfs IN (0, 1)),
    upstream_etag       TEXT,
    created_at          TEXT NOT NULL,
    UNIQUE (revision_id, file_path)
);
CREATE INDEX IF NOT EXISTS idx_tree_entries_blob ON tree_entries (blob_sha256);

-- 10. Per-chunk state for crash-resumable 16 MiB downloads
CREATE TABLE IF NOT EXISTS blob_chunks (
    blob_sha256         TEXT NOT NULL REFERENCES blobs(sha256) ON DELETE CASCADE,
    chunk_index         INTEGER NOT NULL CHECK (chunk_index >= 0),
    offset_bytes        INTEGER NOT NULL,
    length_bytes        INTEGER NOT NULL,
    blake3_hex          TEXT,
    completed_at        TEXT NOT NULL,
    PRIMARY KEY (blob_sha256, chunk_index)
);

-- 11. Redis-less durable async job queue
CREATE TABLE IF NOT EXISTS sync_jobs (
    id                  TEXT PRIMARY KEY,
    job_type            TEXT NOT NULL
                        CHECK (job_type IN ('prewarm', 'replicate_pull', 'replicate_push', 'bundle_import', 'gc')),
    repository_id       TEXT REFERENCES repositories(id) ON DELETE CASCADE,
    target_revision     TEXT,
    payload             TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(payload)),
    status              TEXT NOT NULL DEFAULT 'pending'
                        CHECK (status IN ('pending', 'running', 'succeeded', 'failed', 'cancelled')),
    priority            INTEGER NOT NULL DEFAULT 0,
    progress_bytes      INTEGER NOT NULL DEFAULT 0,
    total_bytes         INTEGER NOT NULL DEFAULT 0,
    worker_id           TEXT,
    attempts            INTEGER NOT NULL DEFAULT 0,
    max_attempts        INTEGER NOT NULL DEFAULT 5,
    next_run_at         TEXT NOT NULL,
    started_at          TEXT,
    heartbeat_at        TEXT,
    finished_at         TEXT,
    last_error          TEXT,
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_sync_jobs_claim
    ON sync_jobs (status, next_run_at, priority DESC, created_at ASC);
CREATE INDEX IF NOT EXISTS idx_sync_jobs_repo
    ON sync_jobs (repository_id, created_at DESC);

-- 12. Enterprise audit events
CREATE TABLE IF NOT EXISTS audit_events (
    id                  TEXT PRIMARY KEY,
    actor_user_id       TEXT REFERENCES users(id) ON DELETE SET NULL,
    actor_token_prefix  TEXT,
    client_ip           TEXT,
    action              TEXT NOT NULL,
    project_name        TEXT,
    repo_name           TEXT,
    revision_ref        TEXT,
    bytes_transferred   INTEGER NOT NULL DEFAULT 0,
    cache_hit_mode      TEXT,
    status_code         INTEGER NOT NULL,
    duration_ms         INTEGER NOT NULL DEFAULT 0,
    detail              TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(detail)),
    created_at          TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_audit_events_created_at ON audit_events (created_at DESC);
CREATE INDEX IF NOT EXISTS idx_audit_events_repo
    ON audit_events (project_name, repo_name, created_at DESC);
