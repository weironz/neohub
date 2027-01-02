use crate::auth;
use crate::git_http;
use crate::lfs;
use crate::metadata;
use crate::resolve;
use crate::state::HfAppState;
use crate::upload;
use axum::routing::{delete, get, post, put};
use axum::Router;

pub fn router() -> Router<HfAppState> {
    Router::new()
        .route("/api/validate-yaml", post(metadata::handle_validate_yaml))
        .route("/api/whoami-v2", get(auth::handle_whoami))
        // Repo lifecycle & upload APIs
        .route("/api/repos/create", post(upload::handle_create_repo))
        .route("/api/repos/delete", delete(upload::handle_delete_repo))
        .route(
            "/api/{repo_type}/{ns}/{repo}/preupload/{rev}",
            post(upload::handle_preupload),
        )
        .route(
            "/api/{repo_type}/{ns}/{repo}/commit/{rev}",
            post(upload::handle_commit),
        )
        // Internal HMAC-signed LFS streaming endpoints
        .route(
            "/api/internal/lfs/objects/{oid}",
            put(lfs::handle_lfs_put).get(lfs::handle_lfs_get),
        )
        .route(
            "/api/internal/lfs/verify/{oid}",
            post(lfs::handle_lfs_verify),
        )
        // Listing & metadata endpoints
        .route("/api/{repo_type}", get(metadata::handle_list_repos))
        .route(
            "/api/{repo_type}/{ns}/{repo}",
            get(metadata::handle_repo_info),
        )
        .route(
            "/api/{repo_type}/{ns}/{repo}/revision/{rev}",
            get(metadata::handle_repo_info_revision),
        )
        .route(
            "/api/{repo_type}/{ns}/{repo}/tree/{rev}",
            get(metadata::handle_tree_root),
        )
        .route(
            "/api/{repo_type}/{ns}/{repo}/tree/{rev}/{*path}",
            get(metadata::handle_tree_path),
        )
        .route(
            "/api/{repo_type}/{ns}/{repo}/paths-info/{rev}",
            post(metadata::handle_paths_info),
        )
        .route(
            "/api/{repo_type}/{ns}/{repo}/treesize/{rev}",
            get(metadata::handle_treesize),
        )
        .route(
            "/api/{repo_type}/{ns}/{repo}/refs",
            get(metadata::handle_refs),
        )
        .route(
            "/api/{repo_type}/{ns}/{repo}/commits/{rev}",
            get(metadata::handle_commits),
        )
        // Git smart HTTP (read-only upload-pack; `{repo}` captures `name.git` too
        // since Axum/matchit disallows partial-segment parameters, and handlers
        // strip a trailing `.git` suffix).
        .route("/{ns}/{repo}/info/refs", get(git_http::handle_info_refs))
        .route(
            "/{ns}/{repo}/git-upload-pack",
            post(git_http::handle_upload_pack),
        )
        // Git LFS Batch API (static literal prefixes avoid Axum 0.8 matchit conflicts)
        .route(
            "/datasets/{ns}/{repo}/info/lfs/objects/batch",
            post(lfs::handle_dataset_lfs_batch),
        )
        .route(
            "/spaces/{ns}/{repo}/info/lfs/objects/batch",
            post(lfs::handle_space_lfs_batch),
        )
        .route(
            "/{ns}/{repo}/info/lfs/objects/batch",
            post(lfs::handle_model_lfs_batch),
        )
        // Download hot path (static literal prefixes avoid Axum 0.8 matchit conflicts)
        .route(
            "/api/resolve-cache/{repo_type}/{ns}/{repo}/{rev}/{*path}",
            get(resolve::handle_typed_resolve).head(resolve::handle_typed_resolve),
        )
        .route(
            "/datasets/{ns}/{repo}/resolve/{rev}/{*path}",
            get(resolve::handle_dataset_resolve).head(resolve::handle_dataset_resolve),
        )
        .route(
            "/spaces/{ns}/{repo}/resolve/{rev}/{*path}",
            get(resolve::handle_space_resolve).head(resolve::handle_space_resolve),
        )
        .route(
            "/{ns}/{repo}/resolve/{rev}/{*path}",
            get(resolve::handle_model_resolve).head(resolve::handle_model_resolve),
        )
}
