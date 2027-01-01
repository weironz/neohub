use bytes::Bytes;
use chrono::{Duration as ChronoDur, Utc};
use futures::StreamExt;
use neohub_db::Database;
use neohub_storage::{run_gc_cycle, write_bytes, BoxChunkFuture, CasStore, InflightRegistry};
use neohub_types::{BlobState, StorageConfig};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[tokio::test]
async fn singleflight_32_clients_stream_through_one_fetch() {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    let tmp = tempfile::tempdir().unwrap();
    let db = Database::connect_and_migrate(
        &format!("sqlite://{}?mode=rwc", tmp.path().join("meta.db").display()),
        1,
        8,
    )
    .await
    .unwrap();
    let cas = CasStore::from_config(&StorageConfig {
        fs_root: tmp.path().join("cas").display().to_string(),
        ..Default::default()
    })
    .unwrap();

    // 4 chunks of 64 KiB each = 256 KiB total (using small chunk_size to test multi-chunk streaming fast)
    let chunk_size = 64 * 1024u64;
    let payload: Vec<u8> = (0..(chunk_size * 4))
        .map(|i| ((i * 31 + 7) % 256) as u8)
        .collect();
    let sha = hex::encode(Sha256::digest(&payload));
    let payload_arc = Arc::new(payload.clone());

    let fetch_calls = Arc::new(AtomicUsize::new(0));
    let final_chunk_started = Arc::new(AtomicBool::new(false));
    let saw_early_stream = Arc::new(AtomicBool::new(false));

    let f_calls = fetch_calls.clone();
    let f_final = final_chunk_started.clone();
    let p_clone = payload_arc.clone();
    let fetcher = Arc::new(move |start: u64, end: u64| -> BoxChunkFuture {
        let fc = f_calls.clone();
        let ff = f_final.clone();
        let p = p_clone.clone();
        Box::pin(async move {
            fc.fetch_add(1, Ordering::SeqCst);
            if end + 1 == p.len() as u64 {
                ff.store(true, Ordering::SeqCst);
            }
            // Simulate cross-country latency per chunk
            tokio::time::sleep(Duration::from_millis(80)).await;
            Ok(Bytes::copy_from_slice(&p[start as usize..=end as usize]))
        })
    });

    let registry = InflightRegistry::new(chunk_size, "test-node".into());

    // Spawn 32 concurrent clients
    let mut handles = Vec::new();
    for i in 0..32 {
        let reg = registry.clone();
        let c = cas.clone();
        let d = db.clone();
        let s = sha.clone();
        let f = fetcher.clone();
        let total = payload.len() as u64;
        let ff = final_chunk_started.clone();
        let early = saw_early_stream.clone();
        handles.push(tokio::spawn(async move {
            let (tx, _coalesced) = reg
                .get_or_spawn(s.clone(), Some(s.clone()), total, None, c.clone(), d, f)
                .await
                .unwrap();
            let mut stream = tx.subscribe_range_stream(c, None);
            let mut got = Vec::with_capacity(total as usize);
            let mut first = true;
            while let Some(item) = stream.next().await {
                let bytes = item.unwrap();
                if first && i > 0 && !ff.load(Ordering::SeqCst) {
                    early.store(true, Ordering::SeqCst);
                }
                first = false;
                got.extend_from_slice(&bytes);
            }
            got
        }));
    }

    for h in handles {
        let received = h.await.unwrap();
        assert_eq!(received.len(), payload.len());
        assert_eq!(hex::encode(Sha256::digest(&received)), sha);
    }

    assert_eq!(
        fetch_calls.load(Ordering::SeqCst),
        4,
        "expected exactly 1 upstream fetch per chunk across 32 clients"
    );
    assert!(
        saw_early_stream.load(Ordering::SeqCst),
        "expected follower clients to stream chunk 0 before final chunk download started"
    );
    // Leader may finish full-file SHA-256 + atomic rename a few ms after followers finish reading chunk 3
    for _ in 0..50 {
        if cas.exists(&sha).await.unwrap() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(cas.exists(&sha).await.unwrap());
}

#[tokio::test]
async fn singleflight_downloads_chunks_with_configured_concurrency() {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    let tmp = tempfile::tempdir().unwrap();
    let db = Database::connect_and_migrate(
        &format!("sqlite://{}?mode=rwc", tmp.path().join("meta.db").display()),
        1,
        8,
    )
    .await
    .unwrap();
    let cas = CasStore::from_config(&StorageConfig {
        fs_root: tmp.path().join("cas").display().to_string(),
        ..Default::default()
    })
    .unwrap();

    let chunk_size = 16 * 1024u64;
    let payload: Vec<u8> = (0..(chunk_size * 8))
        .map(|i| ((i * 17 + 3) % 256) as u8)
        .collect();
    let sha = hex::encode(Sha256::digest(&payload));

    let active = Arc::new(AtomicUsize::new(0));
    let max_active = Arc::new(AtomicUsize::new(0));
    let fetch_calls = Arc::new(AtomicUsize::new(0));
    let p_arc = Arc::new(payload.clone());

    let fetcher = {
        let active = active.clone();
        let max_active = max_active.clone();
        let fetch_calls = fetch_calls.clone();
        let p_arc = p_arc.clone();
        Arc::new(move |start: u64, end: u64| -> BoxChunkFuture {
            let active = active.clone();
            let max_active = max_active.clone();
            let fetch_calls = fetch_calls.clone();
            let p_arc = p_arc.clone();
            Box::pin(async move {
                fetch_calls.fetch_add(1, Ordering::SeqCst);
                let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                max_active.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(120)).await;
                active.fetch_sub(1, Ordering::SeqCst);
                Ok(Bytes::copy_from_slice(
                    &p_arc[start as usize..=end as usize],
                ))
            })
        })
    };

    let registry =
        InflightRegistry::new(chunk_size, "parallel-node".into()).with_chunk_concurrency(4);
    let (tx, _) = registry
        .get_or_spawn(
            sha.clone(),
            Some(sha.clone()),
            payload.len() as u64,
            None,
            cas.clone(),
            db.clone(),
            fetcher,
        )
        .await
        .unwrap();
    let final_sha = tx.wait_terminal().await.unwrap();
    assert_eq!(final_sha, sha);

    let observed_max = max_active.load(Ordering::SeqCst);
    assert_eq!(fetch_calls.load(Ordering::SeqCst), 8);
    assert!(
        observed_max >= 2,
        "expected parallel chunk downloads, observed max in-flight = {observed_max}"
    );
    assert!(
        observed_max <= 4,
        "concurrency exceeded configured limit 4: {observed_max}"
    );
    assert!(cas.exists(&sha).await.unwrap());
}

#[tokio::test]
async fn singleflight_priority_requests_do_not_duplicate_chunk_fetches() {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    let tmp = tempfile::tempdir().unwrap();
    let db = Database::connect_and_migrate(
        &format!("sqlite://{}?mode=rwc", tmp.path().join("meta.db").display()),
        1,
        8,
    )
    .await
    .unwrap();
    let cas = CasStore::from_config(&StorageConfig {
        fs_root: tmp.path().join("cas").display().to_string(),
        ..Default::default()
    })
    .unwrap();

    let chunk_size = 16 * 1024u64;
    let payload: Vec<u8> = (0..(chunk_size * 4))
        .map(|i| ((i * 13 + 5) % 256) as u8)
        .collect();
    let sha = hex::encode(Sha256::digest(&payload));
    let p_arc = Arc::new(payload.clone());
    let calls = Arc::new(tokio::sync::Mutex::new(Vec::<usize>::new()));

    let fetcher = {
        let p_arc = p_arc.clone();
        let calls = calls.clone();
        Arc::new(move |start: u64, end: u64| -> BoxChunkFuture {
            let p_arc = p_arc.clone();
            let calls = calls.clone();
            Box::pin(async move {
                calls.lock().await.push((start / chunk_size) as usize);
                tokio::time::sleep(Duration::from_millis(120)).await;
                Ok(Bytes::copy_from_slice(
                    &p_arc[start as usize..=end as usize],
                ))
            })
        })
    };

    let registry = InflightRegistry::new(chunk_size, "prio-node".into()).with_chunk_concurrency(4);
    let (tx, _) = registry
        .get_or_spawn(
            sha.clone(),
            Some(sha.clone()),
            payload.len() as u64,
            None,
            cas.clone(),
            db.clone(),
            fetcher,
        )
        .await
        .unwrap();

    // Mimic a prewarm range subscriber continuously requesting priority for chunk 0.
    let tx_stream = tx.clone();
    let cas_stream = cas.clone();
    let reader = tokio::spawn(async move {
        let mut s = tx_stream.subscribe_range_stream(cas_stream, None);
        let mut got = Vec::new();
        while let Some(item) = s.next().await {
            got.extend_from_slice(&item.unwrap());
        }
        got
    });
    let tx_prio = tx.clone();
    let spam = tokio::spawn(async move {
        for _ in 0..200 {
            // Mimic a range subscriber prioritising the first not-yet-ready chunk.
            if let Some(idx) = tx_prio.current_bitmap().iter().position(|&ready| !ready) {
                tx_prio.request_priority_chunk(idx);
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    });

    let final_sha = tx.wait_terminal().await.unwrap();
    assert_eq!(final_sha, sha);
    assert_eq!(reader.await.unwrap(), payload);
    spam.abort();

    let calls = calls.lock().await.clone();
    assert_eq!(
        calls.len(),
        4,
        "priority spam caused duplicate upstream chunk fetches: {calls:?}"
    );
    let mut unique = calls.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique, vec![0, 1, 2, 3]);
}

#[tokio::test]
async fn singleflight_resumes_from_50_percent_persisted_chunks() {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    let tmp = tempfile::tempdir().unwrap();
    let db = Database::connect_and_migrate(
        &format!("sqlite://{}?mode=rwc", tmp.path().join("meta.db").display()),
        1,
        8,
    )
    .await
    .unwrap();
    let cas = CasStore::from_config(&StorageConfig {
        fs_root: tmp.path().join("cas").display().to_string(),
        ..Default::default()
    })
    .unwrap();

    let chunk_size = 16 * 1024u64;
    let payload: Vec<u8> = (0..(chunk_size * 4)).map(|i| (i % 253) as u8).collect();
    let sha = hex::encode(Sha256::digest(&payload));

    // Pre-populate 50% (chunks 0 and 1) on disk & in blob_chunks
    let staging = cas.inflight_staging_path(&sha);
    let mut partial = vec![0u8; payload.len()];
    partial[..(chunk_size as usize * 2)].copy_from_slice(&payload[..(chunk_size as usize * 2)]);
    tokio::fs::write(&staging, &partial).await.unwrap();
    db.blobs()
        .upsert_downloading(
            &sha,
            payload.len() as i64,
            chunk_size as i32,
            4,
            Some("old"),
        )
        .await
        .unwrap();
    for idx in 0..2 {
        let off = idx as u64 * chunk_size;
        let slice = &payload[off as usize..(off + chunk_size) as usize];
        let b3 = blake3::hash(slice).to_hex().to_string();
        db.blobs()
            .upsert_chunk(&sha, idx, off as i64, chunk_size as i32, Some(&b3))
            .await
            .unwrap();
    }

    let fetched_ranges = Arc::new(tokio::sync::Mutex::new(Vec::<(u64, u64)>::new()));
    let fr = fetched_ranges.clone();
    let p_arc = Arc::new(payload.clone());
    let fetcher = Arc::new(move |start: u64, end: u64| -> BoxChunkFuture {
        let fr = fr.clone();
        let p = p_arc.clone();
        Box::pin(async move {
            fr.lock().await.push((start, end));
            Ok(Bytes::copy_from_slice(&p[start as usize..=end as usize]))
        })
    });

    let registry = InflightRegistry::new(chunk_size, "new-node".into());
    let (tx, _) = registry
        .get_or_spawn(
            sha.clone(),
            Some(sha.clone()),
            payload.len() as u64,
            None,
            cas.clone(),
            db.clone(),
            fetcher,
        )
        .await
        .unwrap();
    let final_sha = tx.wait_terminal().await.unwrap();
    assert_eq!(final_sha, sha);

    let ranges = fetched_ranges.lock().await.clone();
    assert_eq!(
        ranges,
        vec![
            (chunk_size * 2, chunk_size * 3 - 1),
            (chunk_size * 3, chunk_size * 4 - 1)
        ],
        "expected resume to request ONLY remaining 50%"
    );
}

#[tokio::test]
async fn gc_evicts_cold_unpinned_and_protects_pinned_blobs() {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    let tmp = tempfile::tempdir().unwrap();
    let db = Database::connect_and_migrate(
        &format!("sqlite://{}?mode=rwc", tmp.path().join("meta.db").display()),
        1,
        8,
    )
    .await
    .unwrap();
    let cas = CasStore::from_config(&StorageConfig {
        fs_root: tmp.path().join("cas").display().to_string(),
        max_capacity_bytes: Some(10_000),
        ..Default::default()
    })
    .unwrap();

    // 3 blobs * 3000B = 9000B (90% > 85% high watermark)
    let (sha_pinned, sz1) = write_bytes(&cas, &vec![1u8; 3000]).await.unwrap();
    let (sha_cold, sz2) = write_bytes(&cas, &vec![2u8; 3000]).await.unwrap();
    let (sha_warm, sz3) = write_bytes(&cas, &vec![3u8; 3000]).await.unwrap();

    db.blobs()
        .mark_ready(&sha_pinned, sz1 as i64, None)
        .await
        .unwrap();
    db.blobs()
        .mark_ready(&sha_cold, sz2 as i64, None)
        .await
        .unwrap();
    db.blobs()
        .mark_ready(&sha_warm, sz3 as i64, None)
        .await
        .unwrap();

    // Pin the oldest blob; unpinned cold blob should be evicted instead
    db.blobs()
        .set_last_accessed(&sha_pinned, Utc::now() - ChronoDur::hours(10))
        .await
        .unwrap();
    db.blobs()
        .adjust_ref_and_pin(&sha_pinned, 1, 1)
        .await
        .unwrap();
    db.blobs()
        .set_last_accessed(&sha_cold, Utc::now() - ChronoDur::hours(5))
        .await
        .unwrap();
    db.blobs()
        .set_last_accessed(&sha_warm, Utc::now() - ChronoDur::hours(1))
        .await
        .unwrap();

    let registry = InflightRegistry::new(1024, "gc-test".into());
    let report = run_gc_cycle(&db, &cas, &registry, 85, 70, Duration::from_secs(60))
        .await
        .unwrap();

    assert_eq!(report.evicted_blobs, 1);
    assert_eq!(report.evicted_bytes, 3000);
    assert!(report.used_bytes_after <= 7000);
    assert!(
        cas.exists(&sha_pinned).await.unwrap(),
        "pinned blob must survive GC"
    );
    assert!(
        !cas.exists(&sha_cold).await.unwrap(),
        "cold unpinned blob must be evicted"
    );
    assert_eq!(
        db.blobs()
            .get(&sha_cold)
            .await
            .unwrap()
            .unwrap()
            .storage_state,
        BlobState::Evicted
    );
    assert!(
        cas.exists(&sha_warm).await.unwrap(),
        "warm blob should remain once <= low watermark"
    );
}
