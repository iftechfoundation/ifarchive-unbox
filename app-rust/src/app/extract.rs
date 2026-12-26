/*

IF Archive Unboxing server: File extraction
===========================================

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

use core::str::FromStr;
use std::sync::LazyLock;

use axum::body::Body;
use axum::extract::{Path, Query, RawQuery, State};
use axum::response::{IntoResponse, Redirect, Response};
use camino::{Utf8Path};
use file_type::FileType;
use http::{header, Request, StatusCode};
use http::uri::Authority;
use percent_encoding::utf8_percent_encode;
use regex::Regex;
use serde::{Deserialize, Serialize};
use unicase::UniCase;

use crate::*;

const CACHE_CONTROL_YEAR: &str = "max-age=31536000";

// We'll use this constant to generate ETags, so that caches can be invalidated if we change how things are output
const EXTRACT_VERSION: u32 = 1;

/** A HTML file's `<meta charset` */
static META_CHARSET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)<meta\s+charset=['"]?([\w-]+)['"]?\s*\/?>"#).unwrap());

#[derive(Deserialize, Serialize)]
pub struct ExtractQuery {
    lastmod: Option<String>,
}

pub async fn extract_file(
    Path((hash, path)): Path<(FileHash, String)>,
    Query(query): Query<ExtractQuery>,
    RawQuery(raw_query): RawQuery,
    State(state): State<UnboxerAppState<'_>>,
    request: Request<Body>,
) -> Result<Response, UnboxerError> {
    // Check we have a valid hash
    let file_data = {
        let index = state.archive_index.read()?;

        let Some(file_data) = index.hash_to_file.get(&hash) else {
            return Ok((StatusCode::NOT_FOUND, format!("Unknown file hash: {}", hash)).into_response());
        };

        if index.blocked_files.contains(&hash) {
            return Ok((StatusCode::FORBIDDEN, format!("Cannot handle file: {}", file_data.path)).into_response());
        }

        file_data.clone()
    };

    // Redirect domain if required
    if state.options.subdomains && let Some(authority) = request.headers().get(header::HOST).cloned() {
        let authority = Authority::from_maybe_shared(authority).expect("bad Host header");
        let domain = authority.host();
        let subdomains_count = domain.split('.').count().saturating_sub(state.subdomains_count);
        if subdomains_count > 1 {
            return error_cache_year(StatusCode::BAD_REQUEST, "Too many subdomains");
        }

        // Safe file on subdomain
        if subdomains_count == 1 && !UNSAFE_FILES.is_match(&path)
            && !FileHash::from_str(domain.split('.').next().unwrap()).is_ok_and(|hash| ALLOWED_SUBDOMAINS.contains(&hash))
        {
            return Ok(Redirect::temporary(&format!("//{}/{}/{}?lastmod={}", state.options.domain, hash, utf8_percent_encode(&path, REDIRECT_FILE_SET), file_data.timestamp)).into_response());
        }

        // Unsafe file on main domain
        if subdomains_count == 0 && UNSAFE_FILES.is_match(&path) {
            return Ok((
                [(header::CACHE_CONTROL, CACHE_CONTROL_YEAR)],
                Redirect::permanent(&format!("//{}.{}/{}/{}", hash, state.options.domain, hash, utf8_percent_encode(&path, REDIRECT_FILE_SET))),
            ).into_response());
        }
    }

    // Redirect folder views back to the index
    if path.ends_with("/") {
        return Ok(Redirect::permanent(&format!("/?url=/if-archive/{}", utf8_percent_encode(&file_data.path, REDIRECT_FILE_SET))).into_response());
    }

    // Revalidate before opening the archive, but only after domain and folder redirects.
    let etag = format!("\"{:x}:{:x}\"", EXTRACT_VERSION, file_data.timestamp);
    let mut response = Response::builder().header(header::ETAG, &etag);
    if let Some(lastmod) = query.lastmod && !lastmod.is_empty() {
        response = response.header(header::CACHE_CONTROL, CACHE_CONTROL_YEAR);
    }
    if request.headers().get(header::IF_NONE_MATCH).is_some_and(|value| value == &etag) {
        return Ok(response.status(StatusCode::NOT_MODIFIED).body(Body::empty()).unwrap());
    }

    // Check the requested file is in the zip
    let details = state.cache.get(hash).await?;
    let file_id = match details.contents.get(&path) {
        Some(raw_name) => *raw_name,
        None => {
            // Support HTML files designed on case-insensitive file systems by looking for files with the same name ignoring case
            let requested_path = UniCase::new(&path);
            for file in details.contents.keys() {
                if UniCase::new(file) == requested_path {
                    let encoded_file = utf8_percent_encode(file, REDIRECT_FILE_SET).to_string();
                    if let Some(raw_query) = raw_query {
                        return Ok(Redirect::temporary(&format!("/{}/{}?{}", hash, encoded_file, raw_query)).into_response());
                    }
                    else {
                        return Ok(Redirect::temporary(&format!("/{}/{}", hash, encoded_file)).into_response());
                    }
                }
            }
            return Ok((StatusCode::NOT_FOUND, format!("{} does not contain file {}", file_data.path, path)).into_response());
        },
    };

    // Type detection
    async fn identify_mime_type(details: &ZipFile, path: &str, id: ZipFileID) -> Result<(String, Option<String>), UnboxerError> {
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
        Err(err) => return Ok((StatusCode::INTERNAL_SERVER_ERROR, format!("Mime type detection error {:#?}", err)).into_response()),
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
        Ok(response.body(Body::from(data)).unwrap())
    }
    // Or else stream the output
    else {
        let body = match details.get_file_body_stream(file_id).await {
            Ok(body) => body,
            Err(err) => return Ok((StatusCode::INTERNAL_SERVER_ERROR, format!("Extraction error {:#?}", err)).into_response()),
        };
        Ok(response.body(body).unwrap())
    }
}

#[cfg(test)]
mod test {
    use axum_test::TestServer;
    use encoding_rs::WINDOWS_1251;
    use http::HeaderValue;
    use rstest::*;
    use crate::app::test::test_server;
    use super::*;

// TODO: check gzip encoding
// Particularly if https://github.com/JosephLenton/axum-test/issues/219 is ever implemented

    const FILFRE_HELPERS_INI: &str = "/0ia9p4q5q4/helpers.ini";

    #[rstest]
    #[case::tar_gz("/07cf36hsc8/fizmo-0.6.1/README.txt", "plain", "Fizmo is a Z-Machine interpreter")]
    #[allow(non_snake_case)]
    #[case::tar_Z("/0ec66tdek2/README", "plain", "sciibin  - view and extract from binscii files")]
    #[case::zip(FILFRE_HELPERS_INI, "plain", "about")]
    #[case::zip_implode("/2henxb723r/TEXT.TXT", "plain", "YOU ARE STANDING AT THE END OF A ROAD")]
    #[case::zip_nested("/2g9vamc0mr/capsula.zip/Solutio.txt", "plain", "Soluzione de \"LA CAPSULA\"")]
    #[case::zip_shrink("/2henxb723r/YES.FOR", "x-fortran", "C  CALL YESX (BELOW) WITH MESSAGES FROM SECTION 6.")]
    #[tokio::test]
    async fn format(#[future] test_server: TestServer, #[case] path: &str, #[case] expected_content_type: &str, #[case] search_text: &str) {
        test_server.await.get(path).await
            .assert_status_ok()
            .assert_header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
            .assert_header(header::CACHE_CONTROL, "max-age=1")
            .assert_header(header::CONTENT_TYPE, format!("text/{}; charset=UTF-8", expected_content_type))
            .assert_contains_header(header::ETAG)
            .assert_text_contains(search_text);
    }

    #[rstest]
    #[case::binary("/0ia9p4q5q4/filfre.exe", "application/octet-stream", _)]
    #[case::gblorb("/2jxm5epanu/Nightfall.gblorb", "application/x-blorb;profile=\"glulx\"", _)]
    #[case::mp3("/2rffvaiqp8/gorgocomehome.mp3", "audio/mpeg", _)]
    #[case::pdf("/2jxm5epanu/Nightfall%20Map.pdf", "application/pdf", _)]
    #[case::png("/2rffvaiqp8/images/captain.png", "image/png", true)]
    #[case::unknown("/19ozsz9ik1/CASTLE2.D$$", "application/octet-stream", _)]
    #[tokio::test]
    async fn content_type(#[future] test_server: TestServer, #[case] path: &str, #[case] expected_content_type: &str, #[case(default)] skip_response_encoding: bool) {
        let response = test_server.await.get(path)
            .add_header(header::ACCEPT_ENCODING, "gzip").await;
        response.assert_status_ok()
            .assert_header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
            .assert_header(header::CACHE_CONTROL, "max-age=1")
            .assert_header(header::CONTENT_TYPE, expected_content_type)
            .assert_contains_header(header::ETAG);
        if !skip_response_encoding {
            response.assert_header(header::CONTENT_ENCODING, "gzip");
        }
    }

    pub mod unicode {
        use super::*;

        #[rstest]
        #[tokio::test]
        async fn utf8(#[future] test_server: TestServer) {
            test_server.await.get("/2ko14bjbpt/Biblioteca.html")
                .add_header(header::HOST, "2ko14bjbpt.localhost").await
                .assert_status_ok()
                .assert_header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                .assert_header(header::CACHE_CONTROL, "max-age=1")
                .assert_header(header::CONTENT_TYPE, "text/html; charset=UTF-8")
                .assert_contains_header(header::ETAG)
                .assert_text_contains("El astronauta regresó y reprogramó la computadora");
        }

        #[rstest]
        #[tokio::test]
        async fn windows_1251(#[future] test_server: TestServer) {
            let response = test_server.await.get("/1uocvi9esl/Варианты%20Прохождения.txt").await;
            response.assert_status_ok()
                .assert_header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                .assert_header(header::CACHE_CONTROL, "max-age=1")
                .assert_header(header::CONTENT_TYPE, "text/plain; charset=windows-1251")
                .assert_contains_header(header::ETAG);
            assert!(WINDOWS_1251.decode(response.as_bytes()).0.contains("Как достать свиток из трубки"));
        }
    }

    const FILFRE_HELPERS_INI_LASTMOD: &str = "/0ia9p4q5q4/helpers.ini?lastmod=1359025672";

    #[rstest]
    #[case::does_match(true, false)]
    #[case::no_match(false, false)]
    #[case::does_match_lastmod(true, true)]
    #[case::no_match_lastmod(true, true)]
    #[tokio::test]
    async fn etag(#[future] test_server: TestServer, #[case] does_match: bool, #[case] lastmod: bool, ) {
        let test_server = test_server.await;
        let url = if lastmod {FILFRE_HELPERS_INI_LASTMOD} else {FILFRE_HELPERS_INI};
        let response_etag = test_server.get(url).await.header(header::ETAG);
        let request_etag = if does_match {&response_etag} else {&HeaderValue::from_str("\"0:0\"").unwrap()};
        let expected_status = if does_match {StatusCode::NOT_MODIFIED} else {StatusCode::OK};
        let expected_cache_control = format!("max-age={}", if lastmod {31536000} else {1});
        let response = test_server.get(url)
            .add_header(header::IF_NONE_MATCH, request_etag).await;
        response.assert_status(expected_status)
            .assert_header(header::CACHE_CONTROL, expected_cache_control)
            .assert_header(header::ETAG, &response_etag);
        if does_match {
            response.assert_text("");
        }
    }

    #[rstest]
    #[case::no_hash("/fakehash/file.txt", "Unknown file hash")]
    #[case::no_file("/0ia9p4q5q4/README", "does not contain file")]
    #[case::no_file_nested("/2g9vamc0mr/deserto.zip/fake.txt", "does not contain file")]
    #[tokio::test]
    async fn error(#[future] test_server: TestServer, #[case] url: &str, #[case] msg: &str) {
        test_server.await.get(url).await
            .assert_status_not_found()
            .assert_header(header::CACHE_CONTROL, "max-age=1")
            .assert_header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
            .assert_text_contains(msg);
    }

    #[rstest]
    #[tokio::test]
    async fn error_too_many_subdomains(#[future] test_server: TestServer) {
        test_server.await.get("/23trpo9d1a/SHERLOCK.HTM")
            .add_header(header::HOST, "double.subdomains.localhost").await
            .assert_status_bad_request()
            .assert_header(header::CACHE_CONTROL, CACHE_CONTROL_YEAR)
            .assert_header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
            .assert_text_contains("Too many subdomains");
    }
}