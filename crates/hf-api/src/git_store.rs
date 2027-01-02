use neohub_storage::open_blob_stream;
use neohub_types::{NeoHubError, RepoKind, Repository, Result, Revision};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::Mutex;

use crate::state::HfAppState;

/// Non-LFS blobs larger than 32 MiB fall back to LFS pointer representation so
/// git object construction never buffers huge files in memory.
const MAX_INLINE_NON_LFS_BYTES: u64 = 32 * 1024 * 1024;

/// Serializes snapshot builds inside this process so concurrent clone requests
/// for the same commit don't duplicate object construction work.
fn build_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Materialized bare git repository snapshot for a repository revision/ref.
///
/// `dir` is a bare git repository directory suitable for `git upload-pack`.
/// `git_oid` is the synthesized git commit OID stored in refs of `dir`
/// (it may differ from the upstream HF commit_oid because large blobs are
/// represented by LFS pointer objects inside the git tree).
#[derive(Debug, Clone)]
pub struct GitRepoSnapshot {
    pub dir: PathBuf,
    pub git_oid: String,
}

pub(crate) fn git_binary() -> String {
    std::env::var("NEOHUB_GIT_BINARY")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "git".to_string())
}

/// Exact Git LFS v1 pointer text (no trailing blank line).
pub(crate) fn build_lfs_pointer(oid: &str, size: u64) -> String {
    format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize {size}\n")
}

/// Validate a repository-relative file path before embedding it in `git mktree`.
///
/// Rejects absolute paths, backslashes, NUL and other control characters (which
/// could inject `mktree` lines), Windows drive colons, empty segments, and `.`/`..`.
/// Any unsafe entry causes materialization to fail closed with `BadRequest`
/// rather than producing a partial repository.
pub(crate) fn validate_rel_path(path: &str) -> bool {
    if path.is_empty()
        || path.starts_with('/')
        || path.starts_with('\\')
        || path.contains('\\')
        || path.contains(':')
        || path.chars().any(|c| c.is_control())
    {
        return false;
    }
    path.split('/')
        .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

/// Sanitize a ref name into a safe branch component under `refs/heads/`.
pub(crate) fn sanitize_branch_name(raw: &str) -> String {
    let trimmed = raw.trim();
    let base = trimmed.strip_prefix("refs/heads/").unwrap_or(trimmed);
    let mut parts: Vec<String> = Vec::new();
    for seg in base.split('/') {
        let mut s: String = seg
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        while s.contains("..") {
            s = s.replace("..", ".");
        }
        let clean = s.trim_matches('.').trim_start_matches('-');
        if !clean.is_empty() && !clean.ends_with(".lock") {
            parts.push(clean.to_string());
        }
    }
    if parts.is_empty() {
        "snapshot".to_string()
    } else {
        parts.join("/")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PathNode {
    Leaf(String),
    Dir(BTreeMap<String, PathNode>),
}

/// Group `(relative_path, git_blob_sha)` pairs into a nested directory trie.
pub(crate) fn build_path_tree(blobs: &[(String, String)]) -> BTreeMap<String, PathNode> {
    let mut root = BTreeMap::new();
    for (path, sha) in blobs {
        let segments: Vec<&str> = path.split('/').collect();
        insert_segments(&mut root, &segments, sha);
    }
    root
}

fn insert_segments(dir: &mut BTreeMap<String, PathNode>, segments: &[&str], sha: &str) {
    let Some((first, rest)) = segments.split_first() else {
        return;
    };
    if rest.is_empty() {
        dir.insert((*first).to_string(), PathNode::Leaf(sha.to_string()));
        return;
    }
    let entry = dir
        .entry((*first).to_string())
        .or_insert_with(|| PathNode::Dir(BTreeMap::new()));
    if !matches!(entry, PathNode::Dir(_)) {
        *entry = PathNode::Dir(BTreeMap::new());
    }
    if let PathNode::Dir(children) = entry {
        insert_segments(children, rest, sha);
    }
}

pub(crate) async fn find_repo(state: &HfAppState, ns: &str, repo_name: &str) -> Result<Repository> {
    let clean_name = repo_name.strip_suffix(".git").unwrap_or(repo_name);
    for kind in [RepoKind::Model, RepoKind::Dataset, RepoKind::Space] {
        if let Some(repo) = state
            .db
            .repos()
            .get_by_ns_name(ns, kind, clean_name)
            .await?
        {
            return Ok(repo);
        }
    }
    Err(NeoHubError::NotFound(format!(
        "repository {ns}/{clean_name} not found"
    )))
}

async fn resolve_revision(
    state: &HfAppState,
    repo: &Repository,
    ref_name: &str,
) -> Result<(Revision, String)> {
    let requested = ref_name.trim();
    let default_branch = if repo.default_branch.trim().is_empty() {
        "main"
    } else {
        repo.default_branch.trim()
    };
    let lookup = if requested.is_empty() {
        default_branch
    } else {
        requested
    };
    let mut found = state.db.repos().get_revision(repo.id, lookup).await?;
    if found.is_none() {
        let all = state.db.repos().list_revisions(repo.id).await?;
        found = all.into_iter().find(|r| r.commit_oid == lookup);
    }
    let rev = found.ok_or_else(|| {
        NeoHubError::NotFound(format!("revision '{lookup}' not found for repository"))
    })?;
    if !rev.is_complete {
        return Err(NeoHubError::BadRequest("revision not fully cached".into()));
    }
    Ok((rev, lookup.to_string()))
}

fn materialize_cache_root(state: &HfAppState) -> PathBuf {
    state
        .cas
        .fs_root()
        .map(|p| p.join("git-cache"))
        .unwrap_or_else(|| std::env::temp_dir().join("neohub-git-cache"))
}

fn is_safe_cache_component(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

async fn read_marker(dir: &Path) -> Option<String> {
    if !dir.join("HEAD").exists() {
        return None;
    }
    let text = tokio::fs::read_to_string(dir.join(".git-complete"))
        .await
        .ok()?;
    let oid = text.trim().to_string();
    if oid.is_empty() {
        None
    } else {
        Some(oid)
    }
}

async fn run_git_stdin(
    args: &[&std::ffi::OsStr],
    stdin_data: &[u8],
    envs: &[(String, String)],
) -> Result<std::process::Output> {
    let mut cmd = Command::new(git_binary());
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .envs(envs.iter().map(|(k, v)| (k, v)));
    let mut child = cmd.spawn().map_err(|e| {
        NeoHubError::Internal(format!("failed to spawn git ({}): {e}", git_binary()))
    })?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(stdin_data)
            .await
            .map_err(|e| NeoHubError::Internal(format!("write git stdin failed: {e}")))?;
        drop(stdin);
    }
    let out = child
        .wait_with_output()
        .await
        .map_err(|e| NeoHubError::Internal(format!("git process wait failed: {e}")))?;
    if !out.status.success() {
        return Err(NeoHubError::Internal(format!(
            "git command failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(out)
}

fn os_str(s: &str) -> &std::ffi::OsStr {
    std::ffi::OsStr::new(s)
}

async fn run_git_ok(args: &[&std::ffi::OsStr]) -> Result<Vec<u8>> {
    Ok(run_git_stdin(args, &[], &[]).await?.stdout)
}

async fn write_tree_recursive(
    git_dir: &Path,
    nodes: &BTreeMap<String, PathNode>,
) -> Result<String> {
    let mut input = String::new();
    for (name, node) in nodes {
        match node {
            PathNode::Leaf(sha) => {
                input.push_str(&format!("100644 blob {sha}\t{name}\n"));
            }
            PathNode::Dir(children) => {
                let sub_sha = Box::pin(write_tree_recursive(git_dir, children)).await?;
                input.push_str(&format!("040000 tree {sub_sha}\t{name}\n"));
            }
        }
    }
    let out = run_git_stdin(
        &[os_str("--git-dir"), git_dir.as_os_str(), os_str("mktree")],
        input.as_bytes(),
        &[],
    )
    .await?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

async fn hash_object_cas_blob(
    state: &HfAppState,
    git_dir: &Path,
    sha: &str,
    size: u64,
) -> Result<String> {
    let mut child = Command::new(git_binary())
        .arg("--git-dir")
        .arg(git_dir)
        .args(["hash-object", "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| NeoHubError::Internal(format!("spawn git hash-object failed: {e}")))?;

    let mut stream = open_blob_stream(&state.cas, sha, None, size).await?;
    if let Some(mut stdin) = child.stdin.take() {
        use futures::StreamExt;
        while let Some(chunk) = stream.next().await {
            let bytes = chunk
                .map_err(|e| NeoHubError::Storage(format!("read blob {sha} stream failed: {e}")))?;
            stdin.write_all(&bytes).await.map_err(|e| {
                NeoHubError::Internal(format!("write blob stream to git stdin failed: {e}"))
            })?;
        }
        let _ = stdin.shutdown().await;
        drop(stdin);
    }
    let out = child
        .wait_with_output()
        .await
        .map_err(|e| NeoHubError::Internal(format!("git hash-object wait failed: {e}")))?;
    if !out.status.success() {
        return Err(NeoHubError::Internal(format!(
            "git hash-object failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Materialize (or return a cached) bare git repository for `ns/repo_name` at
/// `ref_name` (branch name, tag name, or commit oid; empty → repo default branch).
///
/// LFS blobs are stored as Git LFS pointers (`oid sha256` matching NeoHub CAS
/// sha256, so the existing LFS Batch API serves the real bytes). Non-LFS blobs
/// larger than 32 MiB also use a pointer to bound memory; smaller non-LFS blobs
/// are streamed from CAS into `git hash-object` without loading into memory.
///
/// Unsafe relative paths in `tree_entries` fail closed with `BadRequest`.
/// Shared by smart-HTTP and SSH transports.
pub async fn materialize_git_repo(
    state: &HfAppState,
    ns: &str,
    repo_name: &str,
    ref_name: &str,
) -> Result<GitRepoSnapshot> {
    let repo = find_repo(state, ns, repo_name).await?;
    let (rev, lookup_ref) = resolve_revision(state, &repo, ref_name).await?;
    if !is_safe_cache_component(&rev.commit_oid) {
        return Err(NeoHubError::BadRequest(format!(
            "invalid commit_oid for git cache: {:?}",
            rev.commit_oid
        )));
    }

    let cache_root = materialize_cache_root(state);
    let target_dir = cache_root.join(repo.id.to_string()).join(&rev.commit_oid);

    if let Some(oid) = read_marker(&target_dir).await {
        return Ok(GitRepoSnapshot {
            dir: target_dir,
            git_oid: oid,
        });
    }

    let _guard = build_lock().lock().await;
    if let Some(oid) = read_marker(&target_dir).await {
        return Ok(GitRepoSnapshot {
            dir: target_dir,
            git_oid: oid,
        });
    }

    let tmp_dir = target_dir.with_file_name(format!(
        "{}.building.{}",
        rev.commit_oid,
        uuid::Uuid::new_v4().simple()
    ));
    if let Some(parent) = target_dir.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| NeoHubError::Storage(format!("create git cache dir failed: {e}")))?;
    }

    let build_res = build_bare_snapshot(state, &repo, &rev, &lookup_ref, &tmp_dir).await;
    let (git_oid, head_branch, ref_branch) = match build_res {
        Ok(v) => v,
        Err(e) => {
            let _ = tokio::fs::remove_dir_all(&tmp_dir).await;
            return Err(e);
        }
    };

    let finalize: Result<()> = async {
        run_git_ok(&[
            os_str("--git-dir"),
            tmp_dir.as_os_str(),
            os_str("update-ref"),
            os_str(&format!("refs/heads/{ref_branch}")),
            os_str(&git_oid),
        ])
        .await?;
        if head_branch != ref_branch {
            run_git_ok(&[
                os_str("--git-dir"),
                tmp_dir.as_os_str(),
                os_str("update-ref"),
                os_str(&format!("refs/heads/{head_branch}")),
                os_str(&git_oid),
            ])
            .await?;
        }
        run_git_ok(&[
            os_str("--git-dir"),
            tmp_dir.as_os_str(),
            os_str("symbolic-ref"),
            os_str("HEAD"),
            os_str(&format!("refs/heads/{head_branch}")),
        ])
        .await?;
        tokio::fs::write(tmp_dir.join(".git-complete"), format!("{git_oid}\n"))
            .await
            .map_err(|e| NeoHubError::Storage(format!("write git marker failed: {e}")))?;
        Ok(())
    }
    .await;

    if let Err(e) = finalize {
        let _ = tokio::fs::remove_dir_all(&tmp_dir).await;
        return Err(e);
    }

    match tokio::fs::rename(&tmp_dir, &target_dir).await {
        Ok(()) => {}
        Err(e) => {
            if let Some(existing_oid) = read_marker(&target_dir).await {
                let _ = tokio::fs::remove_dir_all(&tmp_dir).await;
                return Ok(GitRepoSnapshot {
                    dir: target_dir,
                    git_oid: existing_oid,
                });
            }
            let _ = tokio::fs::remove_dir_all(&tmp_dir).await;
            return Err(NeoHubError::Storage(format!(
                "rename git snapshot cache dir failed: {e}"
            )));
        }
    }

    Ok(GitRepoSnapshot {
        dir: target_dir,
        git_oid,
    })
}

async fn build_bare_snapshot(
    state: &HfAppState,
    repo: &Repository,
    rev: &Revision,
    lookup_ref: &str,
    tmp_dir: &Path,
) -> Result<(String, String, String)> {
    let default_branch = if repo.default_branch.trim().is_empty() {
        "main"
    } else {
        repo.default_branch.trim()
    };
    let head_branch = sanitize_branch_name(default_branch);

    let candidate_branch = if !rev.ref_name.trim().is_empty()
        && rev.ref_name.trim().len() != 40
        && rev.ref_name.trim() != rev.commit_oid
    {
        rev.ref_name.as_str()
    } else if !lookup_ref.is_empty() && lookup_ref.len() != 40 {
        lookup_ref
    } else {
        default_branch
    };
    let ref_branch = sanitize_branch_name(candidate_branch);

    run_git_ok(&[
        os_str("-c"),
        os_str("advice.defaultBranchName=false"),
        os_str("init"),
        os_str("--bare"),
        os_str("--initial-branch"),
        os_str(&head_branch),
        tmp_dir.as_os_str(),
    ])
    .await?;

    let entries = state.db.repos().list_tree_entries(rev.id).await?;
    let mut tree_blobs: Vec<(String, String)> = Vec::with_capacity(entries.len());

    let mut lfs_paths: Vec<String> = Vec::new();
    for entry in &entries {
        if !validate_rel_path(&entry.file_path) {
            return Err(NeoHubError::BadRequest(format!(
                "unsafe file path in revision tree: {:?}",
                entry.file_path
            )));
        }
        let declared_size = entry.size_bytes.max(0) as u64;
        let is_pointer = entry.is_lfs || declared_size > MAX_INLINE_NON_LFS_BYTES;
        let blob_sha = if is_pointer {
            // LFS pointer needs only oid + size; git-lfs fetches content via LFS Batch API.
            if is_simple_gitattributes_path(&entry.file_path) {
                lfs_paths.push(entry.file_path.clone());
            }
            hash_pointer_object(tmp_dir, &entry.blob_sha256, declared_size).await?
        } else {
            // Non-LFS small blob: verify CAS presence via stat_size, then stream into git.
            let real_size = state
                .cas
                .stat_size(&entry.blob_sha256)
                .await?
                .ok_or_else(|| {
                    NeoHubError::NotFound(format!(
                        "non-LFS blob {} not found in CAS",
                        entry.blob_sha256
                    ))
                })?;
            if real_size > MAX_INLINE_NON_LFS_BYTES {
                hash_pointer_object(tmp_dir, &entry.blob_sha256, real_size).await?
            } else {
                hash_object_cas_blob(state, tmp_dir, &entry.blob_sha256, real_size).await?
            }
        };
        tree_blobs.push((entry.file_path.clone(), blob_sha));
    }

    if !lfs_paths.is_empty() && !tree_blobs.iter().any(|(p, _)| p == ".gitattributes") {
        lfs_paths.sort();
        lfs_paths.dedup();
        let body = build_gitattributes(&lfs_paths);
        let blob_sha = hash_git_bytes(tmp_dir, body.as_bytes()).await?;
        tree_blobs.push((".gitattributes".to_string(), blob_sha));
    }

    let path_tree = build_path_tree(&tree_blobs);
    let root_tree = write_tree_recursive(tmp_dir, &path_tree).await?;

    let message = rev
        .commit_message
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("Snapshot of {lookup_ref}"));
    let message_with_nl = if message.ends_with('\n') {
        message
    } else {
        format!("{message}\n")
    };
    let author = rev
        .author_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("NeoHub");
    let date = rev.created_at.to_rfc3339();
    let envs = vec![
        ("GIT_AUTHOR_NAME".into(), author.to_string()),
        ("GIT_AUTHOR_EMAIL".into(), "neohub@localhost".to_string()),
        ("GIT_AUTHOR_DATE".into(), date.clone()),
        ("GIT_COMMITTER_NAME".into(), "NeoHub".to_string()),
        ("GIT_COMMITTER_EMAIL".into(), "neohub@localhost".to_string()),
        ("GIT_COMMITTER_DATE".into(), date),
    ];
    let out = run_git_stdin(
        &[
            os_str("--git-dir"),
            tmp_dir.as_os_str(),
            os_str("commit-tree"),
            os_str(&root_tree),
        ],
        message_with_nl.as_bytes(),
        &envs,
    )
    .await?;
    let git_oid = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if git_oid.is_empty() {
        return Err(NeoHubError::Internal(
            "git commit-tree returned empty oid".into(),
        ));
    }

    Ok((git_oid, head_branch, ref_branch))
}

async fn hash_pointer_object(git_dir: &Path, oid: &str, size: u64) -> Result<String> {
    let pointer = build_lfs_pointer(oid, size);
    let out = run_git_stdin(
        &[
            os_str("--git-dir"),
            git_dir.as_os_str(),
            os_str("hash-object"),
            os_str("-w"),
            os_str("--stdin"),
        ],
        pointer.as_bytes(),
        &[],
    )
    .await?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn is_simple_gitattributes_path(path: &str) -> bool {
    !path.is_empty()
        && path != ".gitattributes"
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-'))
}

fn build_gitattributes(paths: &[String]) -> String {
    let mut s = String::new();
    for p in paths {
        s.push_str(p);
        s.push_str(" filter=lfs diff=lfs merge=lfs -text\n");
    }
    s
}

async fn hash_git_bytes(git_dir: &Path, data: &[u8]) -> Result<String> {
    let out = run_git_stdin(
        &[
            os_str("--git-dir"),
            git_dir.as_os_str(),
            os_str("hash-object"),
            os_str("-w"),
            os_str("--stdin"),
        ],
        data,
        &[],
    )
    .await?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn lfs_pointer_format_matches_spec_exactly() {
        let oid = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let p = build_lfs_pointer(oid, 42);
        assert_eq!(
            p,
            format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize 42\n")
        );
        assert!(!p.ends_with("\n\n"));
    }

    #[test]
    fn rel_path_validation_rejects_unsafe_paths() {
        assert!(validate_rel_path("config.json"));
        assert!(validate_rel_path("sub/dir/weights.safetensors"));
        assert!(validate_rel_path("模型/README.md"));
        for bad in [
            "",
            "../a",
            "a/../b",
            "/etc/passwd",
            "a/./b",
            "./a",
            "a//b",
            "a/",
            "a\\b",
            "C:/windows/system32",
            "bad\0name",
            "line\nbreak",
            "tab\there",
        ] {
            assert!(!validate_rel_path(bad), "expected unsafe: {bad:?}");
        }
    }

    #[test]
    fn path_tree_groups_nested_directories() {
        let tree = build_path_tree(&[
            ("config.json".into(), "sha_a".into()),
            ("sub/dir/a.bin".into(), "sha_b".into()),
            ("sub/b.bin".into(), "sha_c".into()),
        ]);
        assert_eq!(
            tree.get("config.json"),
            Some(&PathNode::Leaf("sha_a".into()))
        );
        let Some(PathNode::Dir(sub)) = tree.get("sub") else {
            panic!("sub must be directory");
        };
        assert_eq!(sub.get("b.bin"), Some(&PathNode::Leaf("sha_c".into())));
        let Some(PathNode::Dir(dir)) = sub.get("dir") else {
            panic!("dir must be nested directory");
        };
        assert_eq!(dir.get("a.bin"), Some(&PathNode::Leaf("sha_b".into())));
    }

    #[test]
    fn branch_sanitize_blocks_ref_traversal_and_options() {
        assert_eq!(sanitize_branch_name("main"), "main");
        assert_eq!(sanitize_branch_name("refs/heads/feature/x"), "feature/x");
        assert_eq!(sanitize_branch_name("../../etc"), "etc");
        assert!(!sanitize_branch_name("--evil").starts_with('-'));
        assert_eq!(sanitize_branch_name(""), "snapshot");
    }

    #[test]
    fn gitattributes_rules_cover_lfs_paths_and_skip_weird_names() {
        assert!(is_simple_gitattributes_path("model-00001.safetensors"));
        assert!(is_simple_gitattributes_path("sub/weights.bin"));
        assert!(!is_simple_gitattributes_path("a b.bin"));
        assert!(!is_simple_gitattributes_path("*.bin"));
        assert!(!is_simple_gitattributes_path(".gitattributes"));
        let s = build_gitattributes(&["a.safetensors".into(), "sub/b.bin".into()]);
        assert_eq!(
            s,
            "a.safetensors filter=lfs diff=lfs merge=lfs -text\nsub/b.bin filter=lfs diff=lfs merge=lfs -text\n"
        );
    }
}
