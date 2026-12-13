/*

IF Archive Unboxing server
==========================

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Json, Response};
use axum::Router;
use axum::routing::{get, post};
use handlebars::Handlebars;
use serde::{Deserialize, Serialize};

use super::*;

#[derive(Clone)]
pub struct UnboxerAppState<'a> {
    archive_index: ArchiveIndexShared,
    cache: ZipCacheShared,
    options: UnboxerOptions,
    templates: Arc<Handlebars<'a>>,
}

pub fn setup_router(archive_index: &ArchiveIndexShared, cache: &ZipCacheShared, options: &UnboxerOptions) -> Router {
    let app = UnboxerAppState {
        archive_index: archive_index.clone(),
        cache: cache.clone(),
        options: options.clone(),
        templates: Arc::new(setup_templates()),
    };

    let router = Router::new()
        .route("/", get(index))
        .route("/", post(recheck_index))
        .route("/{hash}/{*path}", get(extract_file))
        .route("/status", get(status))
        .with_state(app);

    router
}

#[derive(Deserialize)]
struct IndexOptions {
    json: Option<String>,
    open: Option<String>,
    search: Option<String>,
    url: Option<String>,
}

async fn index(
    Query(query): Query<IndexOptions>,
    State(state): State<UnboxerAppState<'_>>,
) -> Result<Response, (StatusCode, String)> {
    // No URL - show the index page
    let Some(url) = query.url else {
        return match state.templates.render("index", &()) {
            Ok(html) => Ok(Html::from(html).into_response()),
            Err(e) => Err((StatusCode::INTERNAL_SERVER_ERROR, format!("Unexpected template error {}", e))),
        }
    };

    // Normalise URLs
    let url = percent_encoding::percent_decode_str(&url).decode_utf8_lossy();
    if !VALID_ORIGINS.is_match(&url) {
        return Err((StatusCode::BAD_REQUEST, "Sorry, we don't support files from outside the IF Archive".to_string()));
    }

    // Remove the "http://domain/" part
    let mut file_path = VALID_ORIGINS.replace(&url, "").into_owned();

    if !file_path.starts_with("if-archive/") {
        return Err((StatusCode::FORBIDDEN, "Sorry, we don't support files outside the if-archive tree".to_string()));
    }

    // Remove "if-archive/" and hash the path
    file_path = file_path[11..].to_string();

    // Handle symlinks
    let hash = {
        let index = state.archive_index.read().unwrap();
        if let Some(dest) = index.symlinked_files.get(&file_path).cloned() {
            file_path = dest;
        }
        else {
            for (src, dest) in &index.symlinked_dirs {
                if file_path.starts_with(src) {
                    let _ = file_path.replace(src, dest);
                    break;
                }
            }
        }

        let Some(hash) = index.path_to_hash.get(&file_path) else {
            return Err((StatusCode::NOT_FOUND, format!("Unknown file: {}", url)));
        };

        if index.blocked_files.contains(hash) {
            return Err((StatusCode::FORBIDDEN, format!("Cannot handle file: {}", url)));
        }

        hash.clone()
    };

    // Get details about this zip file from the cache (downloading it if needed)
    let details = match state.cache.get(hash).await {
        Ok(details) => details,
        Err(e) => return Err((StatusCode::INTERNAL_SERVER_ERROR, format!("Unexpected cache error {:?}", e))),
    };

    // Open (redirect) to a specific file

    // Send and check the Last-Modified/If-Modified-Since headers

    // Search for files

    // JSON
    if query.json.is_some() {
        return Ok(Json::from(JSONResults {
            files: details.contents.clone(),
            hash,
        }).into_response());
    }

    // Look for one index.html file (or one .html file in general) to show with a Start button

    // Show the list of files
    return match state.templates.render("list", &ListResults {
        domain: &state.options.domain,
        files: details.contents.clone(),
        hash,
        label: "Contents of",
        path: &file_path,
        subdomains: state.options.subdomains,
        ..Default::default()
    }) {
        Ok(html) => Ok(Html::from(html).into_response()),
        Err(e) => Err((StatusCode::INTERNAL_SERVER_ERROR, format!("Unexpected template error {}", e))),
    }
}

async fn extract_file() {
    todo!()
}

async fn recheck_index() {
    todo!()
}

async fn status() {
    todo!()
}

#[derive(Serialize)]
struct JSONResults {
    files: Vec<String>,
    hash: FileHash,
}

#[derive(Default, Serialize)]
struct ListResults<'a> {
    all_link: bool,
    domain: &'a str,
    files: Vec<String>,
    hash: FileHash,
    label: &'a str,
    path: &'a str,
    subdomains: bool,
}