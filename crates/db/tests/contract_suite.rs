use chrono::{Duration, Utc};
use neohub_db::repos::audit::NewAuditEvent;
use neohub_db::repos::repositories::NewTreeEntry;
use neohub_db::Database;
use neohub_types::{
    BlobState, JobStatus, JobType, ModelInspectMeta, ProjectKind, ProjectRole, ProjectVisibility,
    RepoKind, SyncJobPayload, SyncMode, TokenScopes, UpstreamHealth, UpstreamKind,
};
use uuid::Uuid;

fn make_sha(seed: char) -> String {
    std::iter::repeat_n(seed, 64).collect()
}

async fn run_contract_suite(db: Database) {
    db.ping().await.expect("db ping failed");

    // Unique suffix so repeated PostgreSQL test runs don't collide.
    let tag = Uuid::now_v7().simple().to_string();
    let short = &tag[..8];

    // 1. Upstreams
    let up_name = format!("hf-test-{short}");
    let up = db
        .upstreams()
        .upsert(
            &up_name,
            UpstreamKind::HuggingFace,
            "https://huggingface.co",
            Some("enc_tok"),
            100,
            true,
            16,
        )
        .await
        .expect("upsert upstream");
    assert_eq!(up.name, up_name);
    db.upstreams()
        .set_health(up.id, UpstreamHealth::Degraded)
        .await
        .expect("set health");
    let up_fetched = db
        .upstreams()
        .get_by_name(&up_name)
        .await
        .expect("get upstream")
        .unwrap();
    assert_eq!(up_fetched.health_status, UpstreamHealth::Degraded);

    // 2. Users + Tokens + Projects + Members
    let username = format!("user-{short}");
    let user = db
        .auth()
        .create_user(&username, None, "argon2id_dummy_hash", false)
        .await
        .expect("create user");
    let temp_user = db
        .auth()
        .create_user(&format!("temp-{short}"), Some("a@b.test"), "hash1", false)
        .await
        .expect("create temp user");
    let updated_temp = db
        .auth()
        .update_user(temp_user.id, Some("c@d.test"), true, false)
        .await
        .expect("update user")
        .expect("user exists");
    assert_eq!(updated_temp.email.as_deref(), Some("c@d.test"));
    assert!(updated_temp.is_sys_admin);
    assert!(!updated_temp.is_active);
    assert!(db
        .auth()
        .update_user_password(temp_user.id, "hash2")
        .await
        .expect("update password"));
    let refetched = db
        .auth()
        .get_user_by_id(temp_user.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(refetched.password_hash, "hash2");
    assert!(db
        .auth()
        .delete_user(temp_user.id)
        .await
        .expect("delete user"));
    assert!(db
        .auth()
        .get_user_by_id(temp_user.id)
        .await
        .unwrap()
        .is_none());

    let proj_name = format!("tenant-{short}");
    let proj = db
        .projects()
        .create_or_get(
            &proj_name,
            "Tenant Demo",
            ProjectVisibility::Private,
            ProjectKind::Hosted,
            Some(1024 * 1024),
        )
        .await
        .expect("create project");
    db.projects()
        .upsert_member(proj.id, user.id, ProjectRole::Developer)
        .await
        .expect("upsert member");
    assert_eq!(
        db.projects()
            .get_member_role(proj.id, user.id)
            .await
            .unwrap(),
        Some(ProjectRole::Developer)
    );

    let tok_sha = make_sha(short.chars().next().unwrap_or('a'));
    let tok_sha = format!("{}{}", &tok_sha[..56], short);
    let mut scopes = TokenScopes::default();
    scopes
        .projects
        .insert(proj_name.clone(), vec!["read".into(), "write".into()]);
    let tok = db
        .auth()
        .create_token(
            Some(user.id),
            "ci-token",
            "nh_w_test",
            &tok_sha,
            &scopes,
            Some(Utc::now() + Duration::hours(1)),
        )
        .await
        .expect("create token");
    let tok_found = db
        .auth()
        .get_token_by_sha256(&tok_sha)
        .await
        .unwrap()
        .expect("token found");
    assert_eq!(tok_found.id, tok.id);
    assert!(tok_found.scopes.can_write_project(&proj_name));
    db.auth().touch_token(tok.id).await.unwrap();

    // 3. Repos + Revisions + Blobs + Tree Entries + Pinning + GC Candidates
    let repo = db
        .repos()
        .create_or_get(
            proj.id,
            "tiny-model",
            RepoKind::Model,
            SyncMode::ProxyCache,
            Some(up.id),
            Some("org/tiny-model"),
            false,
        )
        .await
        .expect("create repo");

    let meta = ModelInspectMeta {
        format: Some("safetensors".into()),
        architecture: Some("LlamaForCausalLM".into()),
        total_parameters: Some(500_000_000),
        parameter_label: Some("500M".into()),
        dominant_dtype: Some("BF16".into()),
        recommended_vram_gb: Some(4),
        ..Default::default()
    };
    db.repos().update_model_meta(repo.id, &meta).await.unwrap();
    let repo_reloaded = db
        .repos()
        .get_by_ns_name(&proj_name, RepoKind::Model, "tiny-model")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(repo_reloaded.model_meta.recommended_vram_gb, Some(4));

    let blob_sha = format!("b1{tag}{tag}")[..64].to_string();
    db.blobs()
        .upsert_downloading(&blob_sha, 2048, 1024, 2, Some("dc-east-1"))
        .await
        .unwrap();
    db.blobs()
        .upsert_chunk(&blob_sha, 0, 0, 1024, Some("b3hash0"))
        .await
        .unwrap();
    let chunks = db.blobs().list_chunks(&blob_sha).await.unwrap();
    assert_eq!(chunks.len(), 1);
    db.blobs()
        .mark_ready(&blob_sha, 2048, Some("application/octet-stream"))
        .await
        .unwrap();
    assert!(db.blobs().list_chunks(&blob_sha).await.unwrap().is_empty());
    assert_eq!(
        db.blobs()
            .get(&blob_sha)
            .await
            .unwrap()
            .unwrap()
            .storage_state,
        BlobState::Ready
    );

    let rev = db
        .repos()
        .upsert_revision(
            repo.id,
            "main",
            &"c".repeat(40),
            None,
            Some("init"),
            Some("tester"),
            true,
        )
        .await
        .unwrap();
    db.repos()
        .replace_tree_entries(
            rev.id,
            repo.id,
            &[NewTreeEntry {
                file_path: "model.safetensors".into(),
                size_bytes: 2048,
                blob_sha256: blob_sha.clone(),
                is_lfs: true,
                upstream_etag: Some(blob_sha.clone()),
            }],
            false,
        )
        .await
        .unwrap();

    // Unpinned proxy_cache blob should appear in GC candidates
    let gc_before = db.blobs().list_gc_candidates(100).await.unwrap();
    assert!(gc_before.iter().any(|b| b.sha256 == blob_sha));

    // Pinning repo excludes blob from GC candidates
    db.repos().set_pinned(repo.id, true).await.unwrap();
    let gc_after_pin = db.blobs().list_gc_candidates(100).await.unwrap();
    assert!(!gc_after_pin.iter().any(|b| b.sha256 == blob_sha));
    db.repos().set_pinned(repo.id, false).await.unwrap();

    // 4. Sync Jobs atomic claim + heartbeat + succeed
    let job_high = db
        .sync_jobs()
        .create(
            JobType::Prewarm,
            Some(repo.id),
            Some("main"),
            &SyncJobPayload {
                namespace: Some(proj_name.clone()),
                repo: Some("tiny-model".into()),
                repo_type: Some(RepoKind::Model),
                pin: true,
                ..Default::default()
            },
            100,
        )
        .await
        .unwrap();
    let _job_low = db
        .sync_jobs()
        .create(
            JobType::Prewarm,
            Some(repo.id),
            Some("main"),
            &SyncJobPayload::default(),
            10,
        )
        .await
        .unwrap();

    let claimed = db
        .sync_jobs()
        .claim_next(&format!("worker-{short}"))
        .await
        .unwrap()
        .expect("should claim a job");
    assert_eq!(claimed.id, job_high.id);
    assert_eq!(claimed.status, JobStatus::Running);
    db.sync_jobs()
        .heartbeat(claimed.id, 1024, 2048)
        .await
        .unwrap();
    db.sync_jobs()
        .mark_succeeded(claimed.id, 2048)
        .await
        .unwrap();
    let done = db.sync_jobs().get(claimed.id).await.unwrap().unwrap();
    assert_eq!(done.status, JobStatus::Succeeded);

    // 5. Audit events
    db.audit()
        .record(NewAuditEvent {
            actor_user_id: Some(user.id),
            actor_token_prefix: Some("nh_w_test".into()),
            action: "repo.pull".into(),
            project_name: Some(proj_name.clone()),
            repo_name: Some("tiny-model".into()),
            revision_ref: Some("main".into()),
            bytes_transferred: 2048,
            cache_hit_mode: Some("hit".into()),
            status_code: 200,
            duration_ms: 12,
            detail: serde_json::json!({"ok": true}),
            ..Default::default()
        })
        .await
        .unwrap();
    let events = db
        .audit()
        .list(Some("repo.pull"), Some(&proj_name), 10)
        .await
        .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].bytes_transferred, 2048);

    // Clean up test rows in reverse dependency order
    db.repos().delete_repo(repo.id).await.unwrap();
    db.auth().delete_token(tok.id).await.unwrap();
    db.upstreams().delete(up.id).await.unwrap();
}

#[tokio::test]
async fn contract_suite_sqlite_wal() {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("meta.db");
    let url = format!("sqlite://{}?mode=rwc", db_path.display());
    let db = Database::connect_and_migrate(&url, 1, 8).await.unwrap();
    assert_eq!(db.dialect(), "sqlite");
    run_contract_suite(db).await;
}

#[tokio::test]
async fn contract_suite_postgres() {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let Ok(url) = std::env::var("NEOHUB_TEST_PG_URL") else {
        eprintln!("NEOHUB_TEST_PG_URL not set; skipping PostgreSQL contract suite");
        return;
    };
    let db = Database::connect_and_migrate(&url, 8, 1).await.unwrap();
    assert_eq!(db.dialect(), "postgres");
    run_contract_suite(db).await;
}
