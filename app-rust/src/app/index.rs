/*

IF Archive Unboxing server: Index handler
=========================================

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

use std::sync::LazyLock;

use axum::body::Body;
use axum::extract::{Query, State};
use axum::response::{Html, IntoResponse, Json, Redirect, Response};
use camino::{Utf8Path, Utf8PathBuf};
use http::{header, Request, StatusCode};
use percent_encoding::utf8_percent_encode;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::*;

/** A HTML file */
static HTML_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.html?$").unwrap());

/** An index.html file */
static INDEX_HTML_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)index\.html?$").unwrap());

// We'll use this constant to generate ETags, so that caches can be invalidated if we change how things are output
const INDEX_VERSION: u32 = 1;

#[derive(Deserialize)]
pub struct IndexQuery {
    json: Option<String>,
    open: Option<String>,
    search: Option<String>,
    url: Option<String>,
}

pub async fn index(
    Query(query): Query<IndexQuery>,
    State(state): State<UnboxerAppState<'_>>,
    request: Request<Body>,
) -> Result<Response, UnboxerError> {
    // No URL - show the index page
    let Some(url) = query.url else {
        return Ok(Html::from(state.templates.render("index", &())?).into_response());
    };
    let url = url.as_str().trim().to_string();

    // Normalise URLs
    let url = percent_encoding::percent_decode_str(&url).decode_utf8_lossy();
    if !VALID_ORIGINS.is_match(&url) {
        return error_cache_year(StatusCode::BAD_REQUEST, "Sorry, we don't support files from outside the IF Archive");
    }

    // Remove the "http://domain/" part
    let mut file_path = VALID_ORIGINS.replace(&url, "").into_owned();

    if !file_path.starts_with("if-archive/") {
        return error_cache_year(StatusCode::FORBIDDEN, "Sorry, we don't support files outside the if-archive tree");
    }

    // Remove "if-archive/" and hash the path
    file_path = file_path[11..].to_string();

    // Handle symlinks directories (symlinked files are just handled by looking up the path)
    let file_data = {
        let index = state.archive_index.read()?;
        for (src, dest) in &index.symlinked_dirs {
            if file_path.starts_with(src) {
                file_path = file_path.replace(src, dest);
                break;
            }
        }

        let Some(file_data) = index.path_to_hash.get(&file_path) else {
            return Ok((StatusCode::NOT_FOUND, format!("Unknown file: {}", url)).into_response());
        };

        if index.blocked_files.contains(&file_data.hash) {
            return Ok((StatusCode::FORBIDDEN, format!("Cannot handle file: {}", url)).into_response());
        }

        file_data.clone()
    };
    // Update file_path in case it's a symlinked file
    file_path = file_data.path;

    // Check the If-None-Match header
    let etag = format!("\"{:x}:{:x}\"", INDEX_VERSION, file_data.timestamp);
    if query.open.is_none()
        && request.headers().get(header::IF_NONE_MATCH).is_some_and(|value| value == &etag)
    {
        return Ok((StatusCode::NOT_MODIFIED, [(header::ETAG, etag)]).into_response());
    }

    // Get details about this zip file from the cache (downloading it if needed)
    let details = state.cache.get(file_data.hash).await?;
    let mut files: Vec<String> = details.contents.keys().cloned().collect();
    files.sort();

    // Open (redirect) to a specific file
    if let Some(open) = query.open {
        let mut open = open.as_str().trim().to_string();

        // Check for the exact file path
        if files.contains(&open) {
            return Ok(Redirect::permanent(&format!("/{}/{}", file_data.hash, utf8_percent_encode(&open, REDIRECT_FILE_SET))).into_response());
        }

        // Look for a file case insensitively, possibly in a subfolder
        let open_regex = match Regex::new(&format!(r"(?i)(^|/){}$", regex::escape(&open))) {
            Ok(regex) => regex,
            Err(_) => return Ok((StatusCode::BAD_REQUEST, "Invalid search term").into_response()),
        };
        let results: Vec<&String> = files.iter().filter(|file| open_regex.is_match(file)).collect();
        if results.len() == 1 {
            return Ok(Redirect::permanent(&format!("/{}/{}", file_data.hash, utf8_percent_encode(results[0], REDIRECT_FILE_SET))).into_response());
        }
        if !results.is_empty() {
            return Ok((StatusCode::BAD_REQUEST, format!("Filename is not unique: {}", open)).into_response());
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
                    Err(_) => return Ok((StatusCode::BAD_REQUEST, "Invalid search term").into_response()),
                };
                let results: Vec<&String> = files.iter().filter(|file| same_type_regexp.is_match(file)).collect();
                if results.len() == 1 {
                    return Ok(Redirect::temporary(&format!("/{}/{}", file_data.hash, utf8_percent_encode(results[0], REDIRECT_FILE_SET))).into_response());
                }
            }
        }
        return Ok((StatusCode::NOT_FOUND, "No matching file").into_response());
    }

    // Send the ETag used for revalidation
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
            Err(_) => return Ok((StatusCode::BAD_REQUEST, "Invalid search term").into_response()),
        };
        let results: Vec<String> = files.into_iter().filter(|file| search_regex.is_match(file)).collect();
        if query.json.is_some() {
            return Ok((
                response.body(()).unwrap(),
                Json::from(JSONResults {
                    files: results,
                    hash: file_data.hash,
                })
            ).into_response());
        }
        else {
            return Ok((response.body(()).unwrap(), Html::from(state.templates.render("list", &ListResults {
                all_link: true,
                canonical: Some(format!("//{}/?url=/if-archive/{}", state.options.domain, file_path)),
                domain: &state.options.domain,
                files: results,
                hash: file_data.hash,
                label: &format!("Files matching {} in", search),
                path: &file_path,
                subdomains: state.options.subdomains,
                title: Some(base_filename.to_string()),
                ..Default::default()
            })?)).into_response());
        }
    }

    // JSON
    if query.json.is_some() {
        return Ok((
            response.body(()).unwrap(),
            Json::from(JSONResults {
                files,
                hash: file_data.hash,
            })
        ).into_response());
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
    Ok((response.body(()).unwrap(), Html::from(state.templates.render("list", &ListResults {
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
    })?)).into_response())
}

#[derive(Serialize)]
struct JSONResults {
    files: Vec<String>,
    hash: FileHash,
}

#[derive(Default, Serialize)]
struct ListResults<'a> {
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