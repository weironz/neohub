//! Read-only Git over SSH server (pure Rust via `russh`).
//!
//! Disabled by default; enabled with `NEOHUB_SSH_ENABLED=1` (or `true`).
//! Authentication is public-key only against `user_ssh_keys` fingerprints.
//! The only permitted exec command is `git-upload-pack <ns>/<repo>`; shell,
//! pty, subsystem, push and all other commands are rejected.

use std::collections::HashMap;
use std::convert::Infallible;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use neohub_hf_api::{git_store, HfAppState};
use neohub_types::{NeoHubError, ProjectVisibility, RepoKind};
use russh::keys::{Algorithm, PrivateKey, PublicKey, PublicKeyBase64};
use russh::server::{Auth, ChannelOpenHandle, Handler, Msg, Session, VerifiedPublicKey};
use russh::{Channel, ChannelId, MethodKind, MethodSet, Pty};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

const PUSH_REJECTED_MSG: &str = "push is not supported over SSH\n";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshUserContext {
    pub user_id: uuid::Uuid,
    pub username: String,
    pub is_sys_admin: bool,
}

pub type KeyLookupFuture = Pin<Box<dyn Future<Output = Option<SshUserContext>> + Send + 'static>>;
pub type KeyLookupFn = Arc<dyn Fn(String) -> KeyLookupFuture + Send + Sync + 'static>;

pub type RepoResolverFuture =
    Pin<Box<dyn Future<Output = Result<PathBuf, String>> + Send + 'static>>;
pub type RepoResolverFn =
    Arc<dyn Fn(SshUserContext, String, String) -> RepoResolverFuture + Send + Sync + 'static>;

/// Strictly parse `git-upload-pack '<ns>/<repo>'` (single, double or no quotes).
///
/// Returns `(namespace, repo_name)` without `.git` suffix. Rejects shell
/// metacharacters, extra arguments, path traversal, absolute paths, leading
/// hyphens/dots and anything outside `[A-Za-z0-9][A-Za-z0-9._-]*` (also no `..`).
pub fn parse_git_upload_pack_cmd(command: &str) -> Option<(String, String)> {
    let trimmed = command.trim();
    if trimmed.contains('\n') || trimmed.contains('\r') || trimmed.contains('\0') {
        return None;
    }
    let rest = trimmed.strip_prefix("git-upload-pack")?;
    // Require whitespace after the program name (so `git-upload-pack-foo` is rejected).
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let arg = rest.trim_start();
    if arg.is_empty() {
        return None;
    }
    let path = if let Some(stripped) = arg.strip_prefix('\'') {
        let inner = stripped.strip_suffix('\'')?;
        if inner.contains('\'') || inner.contains('"') || inner.contains(char::is_whitespace) {
            return None;
        }
        inner
    } else if let Some(stripped) = arg.strip_prefix('"') {
        let inner = stripped.strip_suffix('"')?;
        if inner.contains('"') || inner.contains('\'') || inner.contains(char::is_whitespace) {
            return None;
        }
        inner
    } else {
        if arg.contains(char::is_whitespace) || arg.contains('\'') || arg.contains('"') {
            return None;
        }
        arg
    };

    // `ssh://git@host[:port]/ns/repo` URLs make OpenSSH send an absolute path
    // `git-upload-pack '/ns/repo'`; strip a single leading slash like GitHub/GitLab
    // do (`//ns/repo` stays invalid because ns would be empty).
    let path = path.strip_prefix('/').unwrap_or(path);
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (ns, repo) = path.split_once('/')?;
    if !valid_repo_segment(ns) || !valid_repo_segment(repo) {
        return None;
    }
    Some((ns.to_string(), repo.to_string()))
}

fn valid_repo_segment(s: &str) -> bool {
    !s.is_empty()
        && s.as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_alphanumeric())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        && !s.contains("..")
        && !s.starts_with('-')
        && !s.ends_with('.')
}

/// Parse a standard OpenSSH public key line (`ssh-ed25519 AAAA... [comment]` or
/// `ssh-rsa AAAA... [comment]`).
///
/// Returns `(normalized_public_key, fingerprint)` where `normalized_public_key`
/// is `type base64` (comment stripped) and `fingerprint` is OpenSSH-compatible
/// `SHA256:<base64-no-pad-of-sha256(raw_key_blob)>`.
pub fn parse_openssh_public_key(input: &str) -> Result<(String, String), String> {
    let line = input.trim();
    if line.is_empty() {
        return Err("empty public key".into());
    }
    if line.contains('\n') || line.contains('\r') || line.contains('\0') {
        return Err("public key must be a single OpenSSH line".into());
    }
    let pk =
        PublicKey::from_openssh(line).map_err(|e| format!("invalid OpenSSH public key: {e}"))?;
    Ok(normalize_and_fingerprint(&pk))
}

fn normalize_and_fingerprint(pk: &PublicKey) -> (String, String) {
    let blob = pk.public_key_bytes();
    let b64 = base64::engine::general_purpose::STANDARD.encode(&blob);
    let fp_hash = Sha256::digest(&blob);
    let fp_b64 = base64::engine::general_purpose::STANDARD_NO_PAD.encode(fp_hash);
    (
        format!("{} {}", pk.algorithm().as_str(), b64),
        format!("SHA256:{fp_b64}"),
    )
}

fn key_fingerprint(pk: &PublicKey) -> String {
    normalize_and_fingerprint(pk).1
}

struct OsRngAdapter;

impl russh::keys::ssh_key::rand_core::TryRng for OsRngAdapter {
    type Error = Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Self::Error> {
        Ok(rand::RngCore::next_u32(&mut rand::rngs::OsRng))
    }

    fn try_next_u64(&mut self) -> Result<u64, Self::Error> {
        Ok(rand::RngCore::next_u64(&mut rand::rngs::OsRng))
    }

    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), Self::Error> {
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, dst);
        Ok(())
    }
}

impl russh::keys::ssh_key::rand_core::TryCryptoRng for OsRngAdapter {}

/// Generate a fresh ed25519 host private key purely in Rust.
pub fn generate_ed25519_key() -> Result<PrivateKey, String> {
    PrivateKey::random(&mut OsRngAdapter, Algorithm::Ed25519)
        .map_err(|e| format!("ed25519 key generation failed: {e}"))
}

/// Load an OpenSSH private host key from `path`, or generate and persist one.
/// Parent directory is created and permissions are tightened to 0600 on Unix.
pub async fn load_or_create_host_key(path: &Path) -> Result<PrivateKey, String> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("create host key dir {} failed: {e}", parent.display()))?;
    }
    if let Ok(existing) = tokio::fs::read_to_string(path).await {
        if let Ok(key) = PrivateKey::from_openssh(&existing) {
            return Ok(key);
        }
        tracing::warn!(path = %path.display(), "existing SSH host key unreadable, regenerating");
    }
    let key = generate_ed25519_key()?;
    let pem = key
        .to_openssh(russh::keys::ssh_key::LineEnding::LF)
        .map_err(|e| format!("serialize host key failed: {e}"))?;
    tokio::fs::write(path, pem.as_bytes())
        .await
        .map_err(|e| format!("write host key {} failed: {e}", path.display()))?;
    set_private_file_permissions(path).await;
    Ok(key)
}

async fn set_private_file_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = std::fs::Permissions::from_mode(0o600);
        let _ = tokio::fs::set_permissions(path, perms).await;
    }
    #[cfg(not(unix))]
    let _ = path;
}

fn default_host_key_path(cfg: &neohub_types::NeoHubConfig) -> PathBuf {
    if let Some(dir) = cfg
        .storage
        .local_cache_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return PathBuf::from(dir).join("ssh_host_ed25519_key");
    }
    // Default fs_root is `./data/neohub/cas`; its parent (`./data/neohub`) is a
    // persistent data directory shared across restarts.
    let fs_root = PathBuf::from(&cfg.storage.fs_root);
    let base = fs_root
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(&fs_root);
    base.join("ssh_host_ed25519_key")
}

pub fn ssh_enabled_from_env() -> bool {
    std::env::var("NEOHUB_SSH_ENABLED")
        .ok()
        .map(|v| {
            let v = v.trim();
            v == "1" || v.eq_ignore_ascii_case("true")
        })
        .unwrap_or(false)
}

pub struct SshServerHandle {
    pub local_addr: std::net::SocketAddr,
    shutdown_tx: tokio::sync::broadcast::Sender<()>,
    pub task: JoinHandle<()>,
}

impl SshServerHandle {
    /// Gracefully stop accepting connections and abort all active sessions.
    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(());
    }
}

/// Spawn a configured russh server on an already-bound listener. Generic over
/// injected key lookup and repo-dir resolver so tests can run without a DB.
pub fn start_ssh_server_on_listener(
    listener: TcpListener,
    host_key: PrivateKey,
    key_lookup: KeyLookupFn,
    repo_dir_resolver: RepoResolverFn,
) -> std::io::Result<SshServerHandle> {
    let local_addr = listener.local_addr()?;
    let config = Arc::new(russh::server::Config {
        methods: MethodSet::from(&[MethodKind::PublicKey][..]),
        keys: vec![host_key],
        auth_rejection_time: Duration::from_millis(200),
        auth_rejection_time_initial: Some(Duration::from_millis(0)),
        inactivity_timeout: Some(Duration::from_secs(3600)),
        nodelay: true,
        ..Default::default()
    });

    let core = Arc::new(SshCore {
        key_lookup,
        repo_dir_resolver,
    });
    let listener = Arc::new(listener);
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::broadcast::channel::<()>(1);

    let task = tokio::spawn(async move {
        let mut sessions = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                _ = shutdown_rx.recv() => {
                    sessions.abort_all();
                    break;
                }
                accept_res = listener.accept() => {
                    let (socket, _peer) = match accept_res {
                        Ok(v) => v,
                        Err(e) => {
                            tracing::warn!(error = %e, "SSH listener accept failed");
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            continue;
                        }
                    };
                    if config.nodelay {
                        let _ = socket.set_nodelay(true);
                    }
                    let cfg = config.clone();
                    let handler = SshHandler {
                        core: core.clone(),
                        authed_user: None,
                        channels: HashMap::new(),
                    };
                    sessions.spawn(async move {
                        match russh::server::run_stream(cfg, socket, handler).await {
                            Ok(running_session) => {
                                let _ = running_session.await;
                            }
                            Err(e) => {
                                tracing::debug!(error = %e, "SSH handshake failed");
                            }
                        }
                    });
                }
            }
        }
    });

    Ok(SshServerHandle {
        local_addr,
        shutdown_tx,
        task,
    })
}

/// Entry point called from `run_server` when `NEOHUB_SSH_ENABLED` is truthy.
pub fn maybe_spawn_ssh_server(
    state: &HfAppState,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
) {
    if !ssh_enabled_from_env() {
        return;
    }
    let state = state.clone();
    tokio::spawn(async move {
        let listen = std::env::var("NEOHUB_SSH_LISTEN")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "0.0.0.0:2222".to_string());
        let host_key_path = std::env::var("NEOHUB_SSH_HOST_KEY")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| default_host_key_path(&state.config));

        let host_key = match load_or_create_host_key(&host_key_path).await {
            Ok(k) => k,
            Err(e) => {
                tracing::error!(error = %e, "SSH server disabled: host key init failed");
                return;
            }
        };
        let listener = match TcpListener::bind(&listen).await {
            Ok(l) => l,
            Err(e) => {
                tracing::error!(listen = %listen, error = %e, "SSH server bind failed");
                return;
            }
        };

        let db = state.db.clone();
        let key_lookup: KeyLookupFn = Arc::new(move |fingerprint: String| {
            let db = db.clone();
            Box::pin(async move {
                match db
                    .auth()
                    .find_user_id_by_ssh_fingerprint(&fingerprint)
                    .await
                {
                    Ok(Some(owner)) => Some(SshUserContext {
                        user_id: owner.user_id,
                        username: owner.username,
                        is_sys_admin: owner.is_sys_admin,
                    }),
                    Ok(None) => None,
                    Err(e) => {
                        tracing::warn!(error = %e, "SSH public key lookup failed");
                        None
                    }
                }
            })
        });

        let hf_state = state.clone();
        let repo_dir_resolver: RepoResolverFn = Arc::new(move |user, ns, repo_name| {
            let hf_state = hf_state.clone();
            Box::pin(async move {
                resolve_repo_dir(&hf_state, &user, &ns, &repo_name)
                    .await
                    .map_err(|e| e.to_string())
            })
        });

        match start_ssh_server_on_listener(listener, host_key, key_lookup, repo_dir_resolver) {
            Ok(mut handle) => {
                tracing::info!(listen = %handle.local_addr, host_key = %host_key_path.display(), "Git over SSH server listening (read-only)");
                tokio::select! {
                    _ = async {
                        while shutdown_rx.changed().await.is_ok() {
                            if *shutdown_rx.borrow() {
                                break;
                            }
                        }
                    } => {
                        handle.shutdown();
                        let SshServerHandle { mut task, .. } = handle;
                        let _ = tokio::time::timeout(Duration::from_secs(5), &mut task).await;
                        task.abort();
                    }
                    _ = &mut handle.task => {}
                }
            }
            Err(e) => {
                tracing::error!(error = %e, "failed to start SSH server");
            }
        }
    });
}

async fn resolve_repo_dir(
    state: &HfAppState,
    user: &SshUserContext,
    ns: &str,
    repo_name: &str,
) -> Result<PathBuf, NeoHubError> {
    let mut found_repo = None;
    for kind in [RepoKind::Model, RepoKind::Dataset, RepoKind::Space] {
        if let Some(repo) = state.db.repos().get_by_ns_name(ns, kind, repo_name).await? {
            found_repo = Some(repo);
            break;
        }
    }
    let repo = found_repo.ok_or_else(|| NeoHubError::NotFound("repository not found".into()))?;
    let project = state
        .db
        .projects()
        .get_by_id(repo.project_id)
        .await?
        .ok_or_else(|| NeoHubError::NotFound("project not found".into()))?;
    let is_public = project.visibility == ProjectVisibility::Public && !repo.is_private;
    if !is_public {
        if !user.is_sys_admin {
            let member = state
                .db
                .projects()
                .get_member_role(project.id, user.user_id)
                .await?
                .is_some();
            if !member {
                return Err(NeoHubError::Forbidden(
                    "not authorized to read private repository".into(),
                ));
            }
        }
    }
    let snapshot = git_store::materialize_git_repo(state, ns, repo_name, "").await?;
    Ok(snapshot.dir)
}

// ── russh server & per-connection handler ──

struct SshCore {
    key_lookup: KeyLookupFn,
    repo_dir_resolver: RepoResolverFn,
}

enum StdinEvent {
    Data(Vec<u8>),
    Eof,
}

struct ChannelState {
    stdin_tx: tokio::sync::mpsc::UnboundedSender<StdinEvent>,
    stdin_rx: Option<tokio::sync::mpsc::UnboundedReceiver<StdinEvent>>,
    exec_started: bool,
    bridge_task: Option<JoinHandle<()>>,
}

struct SshHandler {
    core: Arc<SshCore>,
    authed_user: Option<SshUserContext>,
    channels: HashMap<ChannelId, ChannelState>,
}

impl Drop for SshHandler {
    fn drop(&mut self) {
        for (_, mut state) in self.channels.drain() {
            if let Some(task) = state.bridge_task.take() {
                task.abort();
            }
        }
    }
}

impl SshHandler {
    fn reject_exec(
        channel: ChannelId,
        session: &mut Session,
        message: &str,
    ) -> Result<(), russh::Error> {
        // Accept the exec request itself so OpenSSH does not abort immediately
        // with "exec request failed", then deliver stderr + non-zero exit status.
        let _ = session.channel_success(channel);
        let _ = session.extended_data(channel, 1, message.to_string());
        let _ = session.exit_status_request(channel, 1);
        let _ = session.eof(channel);
        let _ = session.close(channel);
        Ok(())
    }
}

impl Handler for SshHandler {
    type Error = russh::Error;

    async fn auth_password(&mut self, _user: &str, _password: &str) -> Result<Auth, Self::Error> {
        Ok(Auth::reject())
    }

    async fn auth_publickey(
        &mut self,
        _user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        let fingerprint = key_fingerprint(key.public_key);
        match (self.core.key_lookup)(fingerprint).await {
            Some(ctx) => {
                self.authed_user = Some(ctx);
                Ok(Auth::Accept)
            }
            None => Ok(Auth::reject()),
        }
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        let (stdin_tx, stdin_rx) = tokio::sync::mpsc::unbounded_channel();
        self.channels.insert(
            channel.id(),
            ChannelState {
                stdin_tx,
                stdin_rx: Some(stdin_rx),
                exec_started: false,
                bridge_task: None,
            },
        );
        // Drop the russh Channel receiver immediately: incoming channel bytes
        // are delivered via Handler::data, and a closed receiver makes russh's
        // internal channel-queue send a non-blocking no-op.
        drop(channel);
        reply.accept().await;
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if let Some(state) = self.channels.get(&channel) {
            let _ = state.stdin_tx.send(StdinEvent::Data(data.to_vec()));
        }
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        channel: ChannelId,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if let Some(state) = self.channels.get(&channel) {
            let _ = state.stdin_tx.send(StdinEvent::Eof);
        }
        Ok(())
    }

    async fn channel_close(
        &mut self,
        channel: ChannelId,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if let Some(mut state) = self.channels.remove(&channel) {
            if let Some(task) = state.bridge_task.take() {
                task.abort();
            }
        }
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let _ = session.channel_failure(channel);
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        _name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let _ = session.channel_failure(channel);
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        _col_width: u32,
        _row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _modes: &[(Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let _ = session.channel_failure(channel);
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let command = std::str::from_utf8(data).unwrap_or("");
        let parsed = parse_git_upload_pack_cmd(command);
        let is_push = command.trim_start().starts_with("git-receive-pack");
        let reject_msg = if is_push {
            PUSH_REJECTED_MSG
        } else {
            "unsupported command or access denied over SSH\n"
        };
        let Some(user) = self.authed_user.clone() else {
            Self::reject_exec(channel, session, reject_msg)?;
            return Ok(());
        };
        let can_exec = self.channels.get(&channel).is_some_and(|s| !s.exec_started);
        if !can_exec || parsed.is_none() {
            Self::reject_exec(channel, session, reject_msg)?;
            return Ok(());
        }
        let Some((ns, repo_name)) = parsed else {
            return Ok(());
        };
        let Some(state) = self.channels.get_mut(&channel) else {
            Self::reject_exec(channel, session, reject_msg)?;
            return Ok(());
        };
        let Some(stdin_rx) = state.stdin_rx.take() else {
            Self::reject_exec(channel, session, reject_msg)?;
            return Ok(());
        };
        state.exec_started = true;

        session.channel_success(channel)?;
        let handle = session.handle();
        let core = self.core.clone();

        let bridge = tokio::spawn(async move {
            let dir = match (core.repo_dir_resolver)(user, ns, repo_name).await {
                Ok(dir) => dir,
                Err(msg) => {
                    let _ = handle.extended_data(channel, 1, msg).await;
                    let _ = handle.exit_status_request(channel, 1).await;
                    let _ = handle.eof(channel).await;
                    let _ = handle.close(channel).await;
                    return;
                }
            };

            let git_bin = std::env::var("NEOHUB_GIT_BINARY")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "git".to_string());

            let mut cmd = tokio::process::Command::new(&git_bin);
            cmd.arg("upload-pack")
                .arg("--")
                .arg(&dir)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);

            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(e) => {
                    let _ = handle
                        .extended_data(
                            channel,
                            1,
                            format!("failed to spawn git upload-pack: {e}\n"),
                        )
                        .await;
                    let _ = handle.exit_status_request(channel, 1).await;
                    let _ = handle.close(channel).await;
                    return;
                }
            };

            let mut child_stdin = child.stdin.take();
            let mut child_stdout = child.stdout.take();
            let mut child_stderr = child.stderr.take();

            let (done_tx, mut done_rx) = tokio::sync::oneshot::channel::<()>();

            let stdin_fut = async move {
                let mut stdin_rx = stdin_rx;
                let Some(stdin) = child_stdin.as_mut() else {
                    return;
                };
                loop {
                    tokio::select! {
                        _ = &mut done_rx => break,
                        ev = stdin_rx.recv() => {
                            match ev {
                                Some(StdinEvent::Data(bytes)) => {
                                    if stdin.write_all(&bytes).await.is_err() {
                                        break;
                                    }
                                }
                                Some(StdinEvent::Eof) | None => {
                                    let _ = stdin.shutdown().await;
                                    break;
                                }
                            }
                        }
                    }
                }
                let _ = stdin.shutdown().await;
            };

            let stdout_fut = async {
                let Some(stdout) = child_stdout.as_mut() else {
                    return;
                };
                let mut buf = vec![0u8; 32 * 1024];
                loop {
                    match stdout.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if handle.data(channel, buf[..n].to_vec()).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            };

            let err_handle = handle.clone();
            let stderr_fut = async move {
                let Some(stderr) = child_stderr.as_mut() else {
                    return;
                };
                let mut buf = vec![0u8; 16 * 1024];
                loop {
                    match stderr.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if err_handle
                                .extended_data(channel, 1, buf[..n].to_vec())
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                }
            };

            let status_fut = async {
                let st = child.wait().await;
                let _ = done_tx.send(());
                st
            };

            let (status, _, _, _) = tokio::join!(status_fut, stdout_fut, stderr_fut, stdin_fut);
            let code = status.ok().and_then(|s| s.code()).unwrap_or(1).max(0) as u32;
            let _ = handle.exit_status_request(channel, code).await;
            let _ = handle.eof(channel).await;
            let _ = handle.close(channel).await;
        });

        if let Some(state) = self.channels.get_mut(&channel) {
            state.bridge_task = Some(bridge);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh::keys::HashAlg;

    #[test]
    fn parse_upload_pack_valid_forms() {
        assert_eq!(
            parse_git_upload_pack_cmd("git-upload-pack 'alice/model-1'"),
            Some(("alice".into(), "model-1".into()))
        );
        assert_eq!(
            parse_git_upload_pack_cmd("git-upload-pack \"alice/model-1.git\""),
            Some(("alice".into(), "model-1".into()))
        );
        assert_eq!(
            parse_git_upload_pack_cmd("git-upload-pack alice/model_1"),
            Some(("alice".into(), "model_1".into()))
        );
        // Regression: `git clone ssh://git@host:2222/alice/model-1` sends
        // `git-upload-pack '/alice/model-1'` with a leading slash.
        assert_eq!(
            parse_git_upload_pack_cmd("git-upload-pack '/alice/model-1'"),
            Some(("alice".into(), "model-1".into()))
        );
        assert_eq!(
            parse_git_upload_pack_cmd(
                "git-upload-pack '/meta-models/Muse-Glimmer-1.5-30B-NVFP4'"
            ),
            Some(("meta-models".into(), "Muse-Glimmer-1.5-30B-NVFP4".into()))
        );
        assert_eq!(
            parse_git_upload_pack_cmd("git-upload-pack '//alice/model-1'"),
            None,
            "double leading slash must be rejected"
        );
        // Leading slash is only a namespace separator (DB lookup, never host fs):
        // `/etc/passwd` means namespace `etc` repo `passwd`, which 404s unless such
        // a repository exists in NeoHub.
        assert_eq!(
            parse_git_upload_pack_cmd("git-upload-pack /etc/passwd"),
            Some(("etc".into(), "passwd".into()))
        );
    }

    #[test]
    fn parse_upload_pack_rejects_injection_and_traversal() {
        let bad = [
            "",
            "git-upload-pack",
            "git-upload-pack ",
            "git-upload-pack-foo ns/repo",
            "git-receive-pack 'ns/repo'",
            "git-upload-pack 'ns/repo' extra",
            "git-upload-pack 'ns/repo'; id; '",
            "git-upload-pack ns/$(id)",
            "git-upload-pack 'ns/`id`'",
            "git-upload-pack ns/repo;a",
            "git-upload-pack ns/repo|id",
            "git-upload-pack ns/repo&a",
            "git-upload-pack a//b",
            "git-upload-pack /../etc/passwd",
            "git-upload-pack ../repo",
            "git-upload-pack ns/../repo",
            "git-upload-pack -ns/repo",
            "git-upload-pack ns/-repo",
            "git-upload-pack ns/.hidden",
            "git-upload-pack .ns/repo",
            "git-upload-pack 'ns/unclosed",
            "git-upload-pack \"ns/unclosed'",
            "git-upload-pack ns/repo\nid",
            "git-upload-pack C:/repo",
        ];
        for cmd in bad {
            assert!(
                parse_git_upload_pack_cmd(cmd).is_none(),
                "expected rejection for {cmd:?}"
            );
        }
    }

    #[test]
    fn openssh_public_key_normalize_and_fingerprint() {
        let key = generate_ed25519_key().unwrap();
        let pk = key.public_key().clone();
        let with_comment = PublicKey::new(pk.key_data().clone(), "alice@laptop")
            .to_openssh()
            .unwrap();
        assert!(with_comment.contains("alice@laptop"));
        let (norm, fp) = parse_openssh_public_key(&format!("{with_comment}\n")).unwrap();
        assert!(!norm.contains("alice@laptop"));
        assert!(norm.starts_with("ssh-ed25519 "));
        assert!(norm.split_whitespace().count() == 2);
        assert!(fp.starts_with("SHA256:"));
        assert!(!fp.contains('='));
        assert_eq!(fp, pk.fingerprint(HashAlg::Sha256).to_string());

        // Different comment, same key blob -> same normalized key and fingerprint.
        let other_comment = PublicKey::new(pk.key_data().clone(), "other")
            .to_openssh()
            .unwrap();
        let (norm2, fp2) = parse_openssh_public_key(&other_comment).unwrap();
        assert_eq!((norm2, fp2), (norm.clone(), fp));

        assert!(parse_openssh_public_key("not-a-key").is_err());
        assert!(parse_openssh_public_key("").is_err());
        assert!(parse_openssh_public_key(&format!("{norm}\n{norm}")).is_err());
    }

    fn find_system_tool(name: &str) -> Option<String> {
        let candidates = [
            name.to_string(),
            format!(r"C:\Windows\System32\OpenSSH\{name}.exe"),
        ];
        for cand in candidates {
            if std::process::Command::new(&cand).arg("-V").output().is_ok() {
                return Some(cand);
            }
        }
        None
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn e2e_git_clone_over_ssh_real_protocol() {
        let Some(ssh_bin) = find_system_tool("ssh") else {
            eprintln!("skipping e2e SSH test: ssh not found");
            return;
        };
        if std::process::Command::new("git")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("skipping e2e SSH test: git not found");
            return;
        }
        let keygen_bin = find_system_tool("ssh-keygen");
        let tmp = tempfile::tempdir().unwrap();

        // 1. Build a real repository with a README commit and a bare clone.
        let work = tmp.path().join("work");
        let bare = tmp.path().join("bare.git");
        let run_git = |args: &[&std::ffi::OsStr]| {
            let out = std::process::Command::new("git")
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run_git(&[
            std::ffi::OsStr::new("init"),
            std::ffi::OsStr::new("-b"),
            std::ffi::OsStr::new("main"),
            work.as_os_str(),
        ]);
        std::fs::write(work.join("README.md"), b"hello over ssh\n").unwrap();
        run_git(&[
            std::ffi::OsStr::new("-C"),
            work.as_os_str(),
            std::ffi::OsStr::new("add"),
            std::ffi::OsStr::new("README.md"),
        ]);
        run_git(&[
            std::ffi::OsStr::new("-C"),
            work.as_os_str(),
            std::ffi::OsStr::new("-c"),
            std::ffi::OsStr::new("user.name=Test"),
            std::ffi::OsStr::new("-c"),
            std::ffi::OsStr::new("user.email=test@example.com"),
            std::ffi::OsStr::new("commit"),
            std::ffi::OsStr::new("-m"),
            std::ffi::OsStr::new("init"),
        ]);
        run_git(&[
            std::ffi::OsStr::new("clone"),
            std::ffi::OsStr::new("--bare"),
            work.as_os_str(),
            bare.as_os_str(),
        ]);

        // 2. Client SSH keys: one authorized, one unauthorized.
        let key1 = tmp.path().join("id_ed25519_good");
        let key2 = tmp.path().join("id_ed25519_bad");
        if let Some(kg) = &keygen_bin {
            for k in [&key1, &key2] {
                let st = std::process::Command::new(kg)
                    .args(["-t", "ed25519", "-q", "-N", "", "-C", "e2e"])
                    .arg("-f")
                    .arg(k)
                    .status()
                    .unwrap();
                assert!(st.success(), "ssh-keygen failed for {}", k.display());
            }
        } else {
            // Pure-Rust fallback if ssh-keygen is unavailable (keys only needed in OpenSSH PEM format).
            for k in [&key1, &key2] {
                let pk = generate_ed25519_key().unwrap();
                std::fs::write(
                    k,
                    pk.to_openssh(russh::keys::ssh_key::LineEnding::LF)
                        .unwrap()
                        .as_bytes(),
                )
                .unwrap();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(k, std::fs::Permissions::from_mode(0o600)).unwrap();
                }
                let pub_line = pk.public_key().to_openssh().unwrap();
                std::fs::write(format!("{}.pub", k.display()), format!("{pub_line}\n")).unwrap();
            }
        }
        let pub1 = std::fs::read_to_string(format!("{}.pub", key1.display())).unwrap();
        let (_, good_fp) = parse_openssh_public_key(&pub1).unwrap();

        let key_lookup: KeyLookupFn = Arc::new(move |fp: String| {
            let good = good_fp.clone();
            Box::pin(async move {
                if fp == good {
                    Some(SshUserContext {
                        user_id: uuid::Uuid::nil(),
                        username: "tester".into(),
                        is_sys_admin: false,
                    })
                } else {
                    None
                }
            })
        });

        let bare_path = bare.clone();
        let repo_dir_resolver: RepoResolverFn = Arc::new(move |_user, ns, repo_name| {
            let dir = bare_path.clone();
            Box::pin(async move {
                if ns == "acme" && repo_name == "demo" {
                    Ok(dir)
                } else {
                    Err("repository not found".to_string())
                }
            })
        });

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host_key = generate_ed25519_key().unwrap();
        let handle =
            start_ssh_server_on_listener(listener, host_key, key_lookup, repo_dir_resolver)
                .unwrap();
        let port = handle.local_addr.port();

        let known_hosts = tmp.path().join("known_hosts");
        std::fs::write(&known_hosts, "").unwrap();
        let fwd = |p: &Path| p.display().to_string().replace('\\', "/");
        let make_ssh_cmd = |key_path: &Path| -> String {
            let ssh_bin_str = fwd(Path::new(&ssh_bin));
            format!(
                "\"{ssh_bin_str}\" -p {port} -i \"{}\" -o IdentitiesOnly=yes -o StrictHostKeyChecking=no -o UserKnownHostsFile=\"{}\" -o BatchMode=yes",
                fwd(key_path),
                fwd(&known_hosts)
            )
        };

        // Authorized clone (scp-like URL -> remote command `git-upload-pack 'acme/demo.git'`).
        let clone_ok_dir = tmp.path().join("clone_ok");
        let ok_out = tokio::time::timeout(
            Duration::from_secs(40),
            tokio::process::Command::new("git")
                .args(["clone", "git@127.0.0.1:acme/demo.git"])
                .arg(&clone_ok_dir)
                .env("GIT_SSH_COMMAND", make_ssh_cmd(&key1))
                .env("GIT_TERMINAL_PROMPT", "0")
                .output(),
        )
        .await
        .expect("git clone timed out")
        .expect("spawn git clone");
        assert!(
            ok_out.status.success(),
            "authorized git clone over SSH failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&ok_out.stdout),
            String::from_utf8_lossy(&ok_out.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(clone_ok_dir.join("README.md"))
                .unwrap()
                .replace("\r\n", "\n"),
            "hello over ssh\n"
        );

        // Push must be rejected even for an authorized clone key.
        let push_out = tokio::time::timeout(
            Duration::from_secs(30),
            tokio::process::Command::new("git")
                .current_dir(&clone_ok_dir)
                .args(["push", "origin", "main"])
                .env("GIT_SSH_COMMAND", make_ssh_cmd(&key1))
                .env("GIT_TERMINAL_PROMPT", "0")
                .output(),
        )
        .await
        .expect("git push timed out")
        .expect("spawn git push");
        assert!(
            !push_out.status.success(),
            "git push over SSH must be rejected"
        );
        assert!(
            String::from_utf8_lossy(&push_out.stderr).contains("push is not supported over SSH")
        );

        // `ssh://` URL form sends `git-upload-pack '/acme/demo.git'` (leading slash).
        let clone_ssh_url_dir = tmp.path().join("clone_ssh_url");
        let url_out = tokio::time::timeout(
            Duration::from_secs(40),
            tokio::process::Command::new("git")
                .args([
                    "clone",
                    &format!("ssh://git@127.0.0.1:{port}/acme/demo.git"),
                ])
                .arg(&clone_ssh_url_dir)
                .env("GIT_SSH_COMMAND", make_ssh_cmd(&key1))
                .env("GIT_TERMINAL_PROMPT", "0")
                .output(),
        )
        .await
        .expect("git ssh:// clone timed out")
        .expect("spawn git ssh:// clone");
        assert!(
            url_out.status.success(),
            "ssh:// URL git clone over SSH failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&url_out.stdout),
            String::from_utf8_lossy(&url_out.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(clone_ssh_url_dir.join("README.md"))
                .unwrap()
                .replace("\r\n", "\n"),
            "hello over ssh\n"
        );

        // Unauthorized key must be rejected by publickey auth.
        let clone_bad_dir = tmp.path().join("clone_bad");
        let bad_out = tokio::time::timeout(
            Duration::from_secs(30),
            tokio::process::Command::new("git")
                .args(["clone", "git@127.0.0.1:acme/demo.git"])
                .arg(&clone_bad_dir)
                .env("GIT_SSH_COMMAND", make_ssh_cmd(&key2))
                .env("GIT_TERMINAL_PROMPT", "0")
                .output(),
        )
        .await
        .expect("unauthorized git clone timed out")
        .expect("spawn unauthorized git clone");
        assert!(
            !bad_out.status.success(),
            "unauthorized key must not be able to clone"
        );

        handle.shutdown();
        handle.task.abort();
    }
}
