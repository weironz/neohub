use crate::metadata;
use crate::resolve;
use crate::state::HfAppState;
use axum::routing::{get, post};
use axum::Router;

pub fn router() -> Router<HfAppState> {
    Router::new()
        .route("/api/validate-yaml", post(metadata::handle_validate_yaml))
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
