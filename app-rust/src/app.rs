/*

IF Archive Unboxing server
==========================

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

use core::str::FromStr;
use std::sync::{Arc, LazyLock};

use axum::body::Body;
use axum::extract::{Path, Query, RawQuery, State};
use axum::{Form, middleware, Router};
use axum::response::{Html, IntoResponse, Json, Redirect, Response};
use axum::routing::{get, post};
use camino::{Utf8Path, Utf8PathBuf};
use file_type::FileType;
use handlebars::Handlebars;
use http::{header, Method, Request, StatusCode};
use http::uri::Authority;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use regex::Regex;
use serde::{Deserialize, Serialize};
use tower::ServiceBuilder;
use tower_http::{compression, cors};
use unicase::UniCase;

use super::*;

// We'll use these constants to generate ETags, so that caches can be invalidated if we change how things are output
const INDEX_VERSION: u32 = 1;
const EXTRACT_VERSION: u32 = 1;

/** A HTML file */
pub static HTML_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.html?$").unwrap());

/** An index.html file */
pub static INDEX_HTML_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)index\.html?$").unwrap());

/** A HTML file's `<meta charset` */
pub static META_CHARSET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)<meta\s+charset=['"]?([\w-]+)['"]?\s*\/?>"#).unwrap());

/** A AsciiSet for redirects */
const REDIRECT_FILE_SET: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'/');

#[derive(Clone)]
pub struct UnboxerAppState<'a> {
    archive_index: ArchiveIndexShared,
    archive_url: String,
    cache: ZipCacheShared,
    options: UnboxerOptions,
    subdomains_count: usize,
    templates: Arc<Handlebars<'a>>,
}

pub fn setup_router(archive_index: &ArchiveIndexShared, cache: &ZipCacheShared, options: &UnboxerOptions) -> Router {
    let authority = Authority::from_maybe_shared(options.domain.clone()).expect("bad domain");
    let app = UnboxerAppState {
        archive_index: archive_index.clone(),
        archive_url: options.archive_url.clone(),
        cache: cache.clone(),
        options: options.clone(),
        subdomains_count: authority.host().split(".").count(),
        templates: Arc::new(setup_templates()),
    };

    Router::new()
        .route("/", get(index))
        .route("/", post(recheck_index))
        .route("/{hash}/{*path}", get(extract_file))
        .route("/status", get(status))
        .with_state(app)
        .layer(
            ServiceBuilder::new()
                .layer(cors::CorsLayer::new()
                    .allow_methods([Method::GET, Method::POST])
                    .allow_origin(cors::Any)
                )
                .layer(compression::CompressionLayer::new())
                .layer(middleware::from_fn(unboxer_middleware))
        )
}

#[derive(Deserialize)]
struct IndexQuery {
    json: Option<String>,
    open: Option<String>,
    search: Option<String>,
    url: Option<String>,
}

async fn index(
    Query(query): Query<IndexQuery>,
    State(state): State<UnboxerAppState<'_>>,
    request: Request<Body>,
) -> Response {
    // No URL - show the index page
    let Some(url) = query.url else {
        match state.templates.render("index", &()) {
            Ok(html) => return Html::from(html).into_response(),
            Err(err) => return (StatusCode::INTERNAL_SERVER_ERROR, format!("Unexpected template error {:#?}", err)).into_response(),
        }
    };
    let url = url.as_str().trim().to_string();

    // Normalise URLs
    let url = percent_encoding::percent_decode_str(&url).decode_utf8_lossy();
    if !VALID_ORIGINS.is_match(&url) {
        return error_cache_year(StatusCode::BAD_REQUEST, "Sorry, we don't support files from outside the IF Archive").into_response();
    }

    // Remove the "http://domain/" part
    let mut file_path = VALID_ORIGINS.replace(&url, "").into_owned();

    if !file_path.starts_with("if-archive/") {
        return error_cache_year(StatusCode::FORBIDDEN, "Sorry, we don't support files outside the if-archive tree").into_response();
    }

    // Remove "if-archive/" and hash the path
    file_path = file_path[11..].to_string();

    // Handle symlinks directories (symlinked files are just handled by looking up the path)
    let file_data = {
        let index = state.archive_index.read().await;
        for (src, dest) in &index.symlinked_dirs {
            if file_path.starts_with(src) {
                file_path = file_path.replace(src, dest);
                break;
            }
        }

        let Some(file_data) = index.path_to_hash.get(&file_path) else {
            return (StatusCode::NOT_FOUND, format!("Unknown file: {}", url)).into_response();
        };

        if index.blocked_files.contains(&file_data.hash) {
            return (StatusCode::FORBIDDEN, format!("Cannot handle file: {}", url)).into_response();
        }

        file_data.clone()
    };
    // Update file_path in case it's a symlinked file
    file_path = file_data.path;

    // Check the If-None-Match header
    let etag = format!("\"{:x}:{:x}\"", INDEX_VERSION, file_data.timestamp);
    if let Some(request_etag) = request.headers().get(header::IF_NONE_MATCH)
        && let Ok(request_etag) = request_etag.to_str()
        && request_etag == etag
    {
        return StatusCode::NOT_MODIFIED.into_response();
    }

    // Get details about this zip file from the cache (downloading it if needed)
    let details = match state.cache.get(file_data.hash).await {
        Ok(details) => details,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, format!("Unexpected cache error {:#?}", e)).into_response(),
    };
    let mut files: Vec<String> = details.contents.keys().cloned().collect();
    files.sort();

    // Open (redirect) to a specific file
    if let Some(open) = query.open {
        let mut open = open.as_str().trim().to_string();

        // Check for the exact file path
        if files.contains(&open) {
            return Redirect::permanent(&format!("/{}/{}", file_data.hash, utf8_percent_encode(&open, REDIRECT_FILE_SET).to_string())).into_response();
        }

        // Look for a file case insensitively, possibly in a subfolder
        let open_regex = match Regex::new(&format!(r"(?i)(^|/){}$", regex::escape(&open))) {
            Ok(regex) => regex,
            Err(_) => return (StatusCode::BAD_REQUEST, "Invalid search term").into_response(),
        };
        let results: Vec<&String> = files.iter().filter(|file| open_regex.is_match(file)).collect();
        if results.len() == 1 {
            return Redirect::permanent(&format!("/{}/{}", file_data.hash, utf8_percent_encode(&results[0], REDIRECT_FILE_SET).to_string())).into_response();
        }
        if !results.is_empty() {
            return (StatusCode::BAD_REQUEST, format!("Filename is not unique: {}", open)).into_response();
        }

        // No matching file, but if enabled we can look for another file of the same type
        if state.options.open_file_of_same_type {
            // Support trying to open ".html"
            if open.starts_with(".") {
                open.insert(0, 'a');
            }
            if let Some(extension) = Utf8Path::new(&open).extension() {
                let same_type_regexp = match Regex::new(&format!(r"(?i)\.{}$", regex::escape(extension))) {
                    Ok(regex) => regex,
                    Err(_) => return (StatusCode::BAD_REQUEST, "Invalid search term").into_response(),
                };
                let results: Vec<&String> = files.iter().filter(|file| same_type_regexp.is_match(file)).collect();
                if results.len() == 1 {
                    return Redirect::temporary(&format!("/{}/{}", file_data.hash, utf8_percent_encode(&results[0], REDIRECT_FILE_SET).to_string())).into_response();
                }
            }
        }
        return (StatusCode::NOT_FOUND, "No matching file").into_response();
    }

    // Send the Last-Modified header
    let response = Response::builder()
        .status(StatusCode::OK)
        .header(header::ETAG, etag);

    // Search for files
    let file_pathbuf = Utf8PathBuf::from(&file_path);
    let base_filename = file_pathbuf.file_name().unwrap();
    if let Some(search) = query.search {
        let search = search.as_str().trim().to_string();
        let search_regex = match Regex::new(&format!(r"(?i){}", regex::escape(&search))) {
            Ok(regex) => regex,
            Err(_) => return (StatusCode::BAD_REQUEST, "Invalid search term").into_response(),
        };
        let results: Vec<String> = files.into_iter().filter(|file| search_regex.is_match(file)).collect();
        if query.json.is_some() {
            return (
                response.body(()).unwrap(),
                Json::from(JSONResults {
                    files: results,
                    hash: file_data.hash,
                })
            ).into_response();
        }
        else {
            return match state.templates.render("list", &ListResults {
                all_link: true,
                archive_url: &state.archive_url,
                canonical: Some(format!("//{}/?url=/if-archive/{}", state.options.domain, file_path)),
                domain: &state.options.domain,
                files: results,
                hash: file_data.hash,
                label: &format!("Files matching {} in", search),
                path: &file_path,
                subdomains: state.options.subdomains,
                title: Some(base_filename.to_string()),
                ..Default::default()
            }) {
                Ok(html) => (response.body(()).unwrap(), Html::from(html)).into_response(),
                Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("Unexpected template error {:#?}", e)).into_response(),
            }
        }
    }

    // JSON
    if query.json.is_some() {
        return (
            response.body(()).unwrap(),
            Json::from(JSONResults {
                files,
                hash: file_data.hash,
            })
        ).into_response();
    }

    // Look for one index.html file (or one .html file in general) to show with a Start button
    let html_files: Vec<&String> = files.iter().filter(|file| HTML_FILE.is_match(file)).collect();
    let start_html = match html_files.len() {
        0 => None,
        1 => Some(html_files[0].clone()),
        _ => {
            // Look for index.html in root position
            if files.contains(&String::from("index.html")) {
                Some(String::from("index.html"))
            }
            else if files.contains(&String::from("index.htm")) {
                Some(String::from("index.htm"))
            }
            else {
                // Or else an index.html file in any subfolder
                let index_files: Vec<&String> = files.iter().filter(|file| INDEX_HTML_FILE.is_match(file)).collect();
                if index_files.len() == 1{
                    Some(index_files[0].clone())
                }
                else {
                    None
                }
            }
        },
    };

    // Show the list of files
    match state.templates.render("list", &ListResults {
        archive_url: &state.archive_url,
        canonical: Some(format!("//{}/?url=/if-archive/{}", state.options.domain, file_path)),
        domain: &state.options.domain,
        files,
        hash: file_data.hash,
        label: "Contents of",
        path: &file_path,
        start_html,
        subdomains: state.options.subdomains,
        title: Some(base_filename.to_string()),
        ..Default::default()
    }) {
        Ok(html) => (response.body(()).unwrap(), Html::from(html)).into_response(),
        //Ok(html) => finish_response(response, Html::from(html)),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("Unexpected template error {:#?}", e)).into_response(),
    }
}

#[derive(Serialize)]
struct JSONResults {
    files: Vec<String>,
    hash: FileHash,
}

#[derive(Default, Serialize)]
struct ListResults<'a> {
    archive_url: &'a str,
    all_link: bool,
    canonical: Option<String>,
    domain: &'a str,
    files: Vec<String>,
    hash: FileHash,
    label: &'a str,
    path: &'a str,
    start_html: Option<String>,
    subdomains: bool,
    title: Option<String>,
}

#[derive(Serialize)]
struct StatusResults {
    cache_entries: usize,
    index_files: usize,
    status: String,
}

#[derive(Deserialize, Serialize)]
struct ExtractQuery {
    lastmod: Option<String>,
}

async fn extract_file(
    Path((hash, path)): Path<(FileHash, String)>,
    Query(query): Query<ExtractQuery>,
    RawQuery(raw_query): RawQuery,
    State(state): State<UnboxerAppState<'_>>,
    request: Request<Body>,
) -> impl IntoResponse {
    // Check we have a valid hash
    let file_data = {
        let index = state.archive_index.read().await;

        let Some(file_data) = index.hash_to_file.get(&hash) else {
            return (StatusCode::NOT_FOUND, format!("Unknown file hash: {}", hash)).into_response();
        };

        if index.blocked_files.contains(&hash) {
            return (StatusCode::FORBIDDEN, format!("Cannot handle file: {}", file_data.path)).into_response();
        }

        file_data.clone()
    };

    // Check the If-None-Match header
    let etag = format!("\"{:x}:{:x}\"", EXTRACT_VERSION, file_data.timestamp);
    if let Some(request_etag) = request.headers().get(header::IF_NONE_MATCH)
        && let Ok(request_etag) = request_etag.to_str()
        && request_etag == etag
    {
        return StatusCode::NOT_MODIFIED.into_response();
    }

    // Redirect domain if required
    if state.options.subdomains && let Some(authority) = request.headers().get(header::HOST).cloned() {
        let authority = Authority::from_maybe_shared(authority).expect("bad Host header");
        let domain  = authority.host();
        let subdomains: Vec<&str> = domain.split(".").collect();
        let subdomain_hash = FileHash::from_str(subdomains[0]).unwrap();
        let subdomains_count = subdomains.len() - state.subdomains_count;

        // Too many subdomains
        // Nginx's caching seems to be combining different domains, making this not worth doing
        /*if subdomains_count > 1 {
            return error_cache_year(StatusCode::BAD_REQUEST, "Too many subdomains").into_response();
        }*/

        // Safe file on subdomain
        if subdomains_count == 1 && !UNSAFE_FILES.is_match(&path) && !ALLOWED_SUBDOMAINS.contains(&subdomain_hash) {
            return Redirect::temporary(&format!("//{}/{}/{}?lastmod={}", state.options.domain, hash, utf8_percent_encode(&path, REDIRECT_FILE_SET).to_string(), file_data.timestamp)).into_response();
        }

        // Unsafe file on main domain
        if subdomains_count == 0 && UNSAFE_FILES.is_match(&path) {
            return (
                [(header::CACHE_CONTROL, "max-age=31536000")],
                Redirect::permanent(&format!("//{}.{}/{}/{}", hash, state.options.domain, hash, utf8_percent_encode(&path, REDIRECT_FILE_SET).to_string())),
            ).into_response();
        }
    }

    // Redirect folder views back to the index
    if path.ends_with("/") {
        return Redirect::permanent(&format!("/?url=/if-archive/{}", utf8_percent_encode(&file_data.path, REDIRECT_FILE_SET).to_string())).into_response();
    }

    // Check the requested file is in the zip
    let details = match state.cache.get(hash).await {
        Ok(details) => details,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, format!("Unexpected cache error {:#?}", e)).into_response(),
    };
    let file_id = match details.contents.get(&path) {
        Some(raw_name) => *raw_name,
        None => {
            // Support HTML files designed on case-insensitive file systems by looking for files with the same name ignoring case
            let requested_path = UniCase::new(&path);
            for file in details.contents.keys() {
                if UniCase::new(file) == requested_path {
                    let encoded_file = utf8_percent_encode(&file, REDIRECT_FILE_SET).to_string();
                    if let Some(raw_query) = raw_query {
                        return Redirect::temporary(&format!("/{}/{}?{}", hash, encoded_file, raw_query)).into_response();
                    }
                    else {
                        return Redirect::temporary(&format!("/{}/{}", hash, encoded_file)).into_response();
                    }
                }
            }
            return (StatusCode::NOT_FOUND, format!("{} does not contain file {}", file_data.path, path)).into_response();
        },
    };

    // Send the Last-Modified header
    let mut response = Response::builder()
        .status(StatusCode::OK)
        .header(header::ETAG, etag);

    // lastmod caching
    if let Some(lastmod) = query.lastmod && !lastmod.is_empty() {
        response = response.header(header::CACHE_CONTROL, "max-age=31536000");
    }

    // Type detection
    async fn identify_mime_type(details: &ZipFile, path: &str, id: usize) -> Result<(String, Option<String>), UnboxerError> {
        let path_as_path = Utf8Path::new(&path);
        let ext = path_as_path.extension().or_else(|| path_as_path.file_name()).unwrap();

        // We define some file types for common extensions
        let mut mime = if let Some(found) = COMMON_FILE_TYPES.get(&ext) {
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
            let header = details.get_file_vec(id, 4096).await?;
            if let Ok(header_text) = std::str::from_utf8(&header) && let Some(captures) = META_CHARSET.captures(header_text) {
                return Ok((mime, Some(captures.get(1).unwrap().as_str().to_string())));
            }
            return Ok((mime, None));
        }

        if mime != "application/octet-stream" {
            return Ok((mime, None));
        }

        // Try the file_type library
        let header = details.get_file_vec(id, 2048).await?;
        let file_type = FileType::from_bytes(header);
        if let Some(new_mime) = file_type.media_types().first() {
            mime = new_mime.to_string();
        }
        Ok((mime, None))
    }

    let (mime, mut charset) = match identify_mime_type(&details, &path, file_id).await {
        Ok(mime) => mime,
        Err(err) => return (StatusCode::INTERNAL_SERVER_ERROR, format!("Mime type detection error {:#?}", err)).into_response(),
    };

    // For text types try to find an encoding
    let mut data: Option<Vec<u8>> = None;
    if charset.is_none() && mime.starts_with("text/") && let Ok((dt, cs)) = details.detect_text_encoding(file_id).await {
        data = Some(dt);
        charset = Some(cs);
    }
    if let Some(charset) = charset {
        response = response.header(header::CONTENT_TYPE, format!("{}; charset={}", mime, charset));
    }
    else {
        response = response.header(header::CONTENT_TYPE, mime);
    }

    // Cloudflare compresses only a small list of MIME types, and they don't include any of our storyfile formats
    // Consult the list to see if we need to set a Cache-control: no-transform header
    // TODO

    // Pipe the unzipped file to body
    // We already have the whole body for text files
    if let Some(data) = data {
        response.body(Body::from(data)).unwrap()
    }
    // Or else stream the output
    else {
        let body = match details.get_file_body_stream(file_id).await {
            Ok(body) => body,
            Err(err) => return (StatusCode::INTERNAL_SERVER_ERROR, format!("Extraction error {:#?}", err)).into_response(),
        };
        response.body(body).unwrap()
    }
}

#[derive(Deserialize)]
struct RecheckQuery {
    recheck_index: Option<String>,
}

#[derive(Deserialize)]
struct RecheckForm {
    key: Option<String>,
}

async fn recheck_index(
    Query(query): Query<RecheckQuery>,
    State(state): State<UnboxerAppState<'_>>,
    Form(form): Form<RecheckForm>,
) -> impl IntoResponse {
    if query.recheck_index.is_none() || form.key.is_none() {
        return (StatusCode::BAD_REQUEST, "Invalid request").into_response();
    }
    let key = state.options.index.recheck_key;
    if key.is_some() {
        if key != form.key {
            return (StatusCode::UNAUTHORIZED, "Secret key does not match").into_response();
        }
    }
    else {
        return (StatusCode::UNAUTHORIZED, "Rechecking is disabled").into_response();
    }
    match state.archive_index.write().await.check_for_updates(false).await {
        Ok(updated) => (StatusCode::OK, if updated {"Index updated"} else {"Index unchanged"}).into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, format!("Error updating index {:#?}", err)).into_response(),
    }
}

async fn status(
    State(state): State<UnboxerAppState<'_>>,
) -> impl IntoResponse {
    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, "private, no-cache, no-store")],
        Json::from(StatusResults {
            cache_entries: state.cache.len(),
            index_files: state.archive_index.read().await.hash_to_file.len(),
            status: "ok".into(),
        })
    )
}

fn error_cache_year(status: StatusCode, message: &'static str) -> impl IntoResponse {
    (
        status,
        [(header::CACHE_CONTROL, "max-age=31536000")],
        message,
    )
}

async fn unboxer_middleware(request: axum::extract::Request, next: middleware::Next) -> Response {
    let mut response = next.run(request).await;

    // Add a Cache-Control header to any response without one
    if response.status() < StatusCode::INTERNAL_SERVER_ERROR {
        let headers = response.headers_mut();
        if !headers.contains_key(header::CACHE_CONTROL) {
            headers.insert(header::CACHE_CONTROL, header::HeaderValue::from_str("max-age=300").unwrap());
        }
    }

    response
}