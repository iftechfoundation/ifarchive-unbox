/*

IF Archive Unboxing server
==========================

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

use core::str::FromStr;
use std::sync::Arc;
use std::time::SystemTime;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, Request, StatusCode};
use axum::response::{Html, IntoResponse, Json, Redirect, Response};
use axum::Router;
use axum::routing::{get, post};
use file_type::FileType;
use handlebars::Handlebars;
use http::uri::Authority;
use serde::{Deserialize, Serialize};
use tower_http::compression::CompressionLayer;
use unicase::UniCase;

use super::*;

#[derive(Clone)]
pub struct UnboxerAppState<'a> {
    archive_index: ArchiveIndexShared,
    cache: ZipCacheShared,
    options: UnboxerOptions,
    subdomains_count: usize,
    templates: Arc<Handlebars<'a>>,
}

pub fn setup_router(archive_index: &ArchiveIndexShared, cache: &ZipCacheShared, options: &UnboxerOptions) -> Router {
    let authority = Authority::from_maybe_shared(options.domain.clone()).expect("bad domain");
    let app = UnboxerAppState {
        archive_index: archive_index.clone(),
        cache: cache.clone(),
        options: options.clone(),
        subdomains_count: authority.host().split(".").count(),
        templates: Arc::new(setup_templates()),
    };

    let router = Router::new()
        .route("/", get(index))
        .route("/", post(recheck_index))
        .route("/{hash}/{*path}", get(extract_file))
        .route("/status", get(status))
        .with_state(app)
        .layer(CompressionLayer::new());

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
            Err(e) => Err((StatusCode::INTERNAL_SERVER_ERROR, format!("Unexpected template error {:#?}", e))),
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
        Err(e) => return Err((StatusCode::INTERNAL_SERVER_ERROR, format!("Unexpected cache error {:#?}", e))),
    };

    // Open (redirect) to a specific file

    // Send and check the Last-Modified/If-Modified-Since headers

    // Search for files

    // JSON
    if query.json.is_some() {
        let mut files: Vec<String> = details.contents.keys().cloned().collect();
        files.sort();
        return Ok(Json::from(JSONResults {
            files,
            hash,
        }).into_response());
    }

    // Look for one index.html file (or one .html file in general) to show with a Start button

    // Show the list of files
    let mut files: Vec<String> = details.contents.keys().cloned().collect();
    files.sort();
    return match state.templates.render("list", &ListResults {
        domain: &state.options.domain,
        files,
        hash,
        label: "Contents of",
        path: &file_path,
        subdomains: state.options.subdomains,
        ..Default::default()
    }) {
        Ok(html) => Ok(Html::from(html).into_response()),
        Err(e) => Err((StatusCode::INTERNAL_SERVER_ERROR, format!("Unexpected template error {:#?}", e))),
    }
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

#[derive(Serialize)]
struct StatusResults {
    cache_entries: usize,
    index_files: usize,
    status: String,
}

async fn extract_file(
    Path((hash, path)): Path<(FileHash, String)>,
    State(state): State<UnboxerAppState<'_>>,
    request: Request<Body>,
) -> impl IntoResponse {
    // Check we have a valid hash
    let file_data = {
        let index = state.archive_index.read().unwrap();

        let Some(file_data) = index.hash_to_file.get(&hash) else {
            return (StatusCode::NOT_FOUND, format!("Unknown file hash: {}", hash)).into_response();
        };

        if index.blocked_files.contains(&hash) {
            return (StatusCode::FORBIDDEN, format!("Cannot handle file: {}", hash)).into_response();
        }

        file_data.clone()
    };

    // Redirect folder views back to the index
    if path.ends_with("/") {
        return Redirect::permanent(&format!("/?url=/if-archive/{}", file_data.path)).into_response();
    }

    // Check the requested file is in the zip
    let details = match state.cache.get(hash).await {
        Ok(details) => details,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, format!("Unexpected cache error {:#?}", e)).into_response(),
    };
    let raw_name = match details.contents.get(&path) {
        Some(raw_name) => raw_name.clone(),
        None => {
            // Support HTML files designed on case-insensitive file systems by looking for files with the same name ignoring case
            let requested_path = UniCase::new(&path);
            for file in details.contents.keys() {
                if UniCase::new(file) == requested_path {
                    return Redirect::temporary(&format!("/{}/{}", hash, file)).into_response();
                }
            }
            return (StatusCode::NOT_FOUND, format!("{} does not contain file {}", file_data.path, path)).into_response();
        },
    };

    // If we have normalised file paths, restore the original path

    // Redirect domain if required
    if state.options.subdomains {
        if let Some(authority) = request.headers().get("Host").cloned() {
            let authority = Authority::from_maybe_shared(authority).expect("bad Host header");
            let domain  = authority.host();
            let subdomains = domain.split(".");
            let subdomain_hash = FileHash::from_str(subdomains.clone().next().unwrap()).unwrap();
            let subdomains_count = subdomains.count() - state.subdomains_count;

            // Too many subdomains
            if subdomains_count > 1 {
                return (StatusCode::BAD_REQUEST, "Too many subdomains").into_response();
            }

            // Safe file on non-subdomain
            if subdomains_count == 1 && !UNSAFE_FILES.is_match(&path) && !ALLOWED_SUBDOMAINS.contains(&subdomain_hash) {
                return Redirect::temporary(&format!("//{}/{}/{}?lastmod={}", &state.options.domain, hash, path, file_data.timestamp.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs())).into_response();
            }

            // Unsafe file on main domain
            if subdomains_count == 0 && UNSAFE_FILES.is_match(&path) {
                return Redirect::temporary(&format!("//{}.{}/{}/{}", hash, &state.options.domain, hash, path)).into_response();
            }
        }
    }

    // lastmod caching

    // Send and check the Last-Modified/If-Modified-Since headers

    // Type detection
    async fn identify_mime_type(details: &ZipFile, path: &str, raw_name: Box<[u8]>) -> Result<(String, Option<String>), UnboxerError> {
        let path_as_path = std::path::Path::new(&path);
        let ext = path_as_path.extension().or_else(|| path_as_path.file_name()).unwrap().to_str().unwrap();

        // We define some file types for common extensions
        let mime = if let Some(found) = COMMON_FILE_TYPES.get(&ext) {
            found.to_string()
        }
        // Or else use mime_guess
        else if let Some(found) = mime_guess::from_ext(ext).first() {
            found.to_string()
        }
        else {
            String::from("application/octet-stream")
        };

        // For HTML, check for a <meta charset>
        if mime == "text/html" {
            let header = details.get_file_vec(path.to_string(), raw_name, 1024).await?;
            if let Ok(header_text) = std::str::from_utf8(&header) {
                if let Some(captures) = META_CHARSET.captures(header_text) {
                    return Ok((mime, Some(captures.get(1).unwrap().as_str().to_string())));
                }
            }
            return Ok((mime, None));
        }

        if mime != "application/octet-stream" {
            return Ok((mime, None));
        }

        // Try the file_type library
        let header = details.get_file_vec(path.to_string(), raw_name, 2048).await?;
        let file_type = FileType::from_bytes(header);
        return Ok((file_type.media_types()[0].to_string(), None));
    }

    let (mut mime, mut charset) = match identify_mime_type(&details, &path, raw_name.clone()).await {
        Ok(mime) => mime,
        Err(err) => return (StatusCode::INTERNAL_SERVER_ERROR, format!("Mime type detection error {:#?}", err)).into_response(),
    };

    // For text types try to find an encoding
    if charset.is_none() && mime.starts_with("text/") {
        match details.detect_text_encoding(path.clone(), raw_name.clone()).await {
            Ok(cs) => charset = Some(cs),
            Err(_) => {},
        };
    }
    if let Some(charset) = charset {
        mime = format!("{}; charset={}", mime, charset);
    }

    // Cloudflare compresses only a small list of MIME types, and they don't include any of our storyfile formats
    // Consult the list to see if we need to set a Cache-control: no-transform header

    // Pipe the unzipped file to body
    // For small zips we'll extract the file directly
    if details.length < 500_000 {
        let body = match details.get_file_all(path.clone(), raw_name).await {
            Ok(body) => body,
            Err(err) => return (StatusCode::INTERNAL_SERVER_ERROR, format!("Extraction error {:#?}", err)).into_response(),
        };
        return Response::builder()
            .status(StatusCode::OK)
            .header("Content-Type", mime)
            .body(Body::from(body)).unwrap();
    }
    // Or else stream the output
    else {
        let stream = match details.get_file_stream(path.clone(), raw_name).await {
            Ok(stream) => stream,
            Err(err) => return (StatusCode::INTERNAL_SERVER_ERROR, format!("Extraction error {:#?}", err)).into_response(),
        };
        return Response::builder()
            .status(StatusCode::OK)
            .header("Content-Type", mime)
            .body(Body::from_stream(stream)).unwrap();
    }
}

async fn recheck_index() {
    todo!()
}

async fn status(
    State(state): State<UnboxerAppState<'_>>,
) -> impl IntoResponse {
    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, "private, no-cache, no-store")],
        Json::from(StatusResults {
            cache_entries: state.cache.len(),
            index_files: state.archive_index.read().unwrap().hash_to_file.len(),
            status: "ok".into(),
        }).into_response()
    )
}