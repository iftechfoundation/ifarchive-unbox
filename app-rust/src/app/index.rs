/*

IF Archive Unboxing server: Index handler
=========================================

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

use std::sync::LazyLock;

use askama::Template;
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

/** Splitting a nested zip path */
static NESTED_ZIP_PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.+?\.zip)/(.+)$").unwrap());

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
    State(state): State<UnboxerAppState>,
    request: Request<Body>,
) -> Result<Response, UnboxerError> {
    // No URL - show the index page
    let Some(url) = query.url else {
        return Ok(Html(IndexResults {}.render()?).into_response());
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
        let plain_error = query.json.is_some();
        let mut open = open.as_str().trim().to_string();

        // Check for the exact file path
        if files.contains(&open) {
            return Ok(Redirect::permanent(&format!("/{}/{}", file_data.hash, utf8_percent_encode(&open, REDIRECT_FILE_SET))).into_response());
        }

        // Look for a file case insensitively, possibly in a subfolder
        let open_regex = match Regex::new(&format!(r"(?i)(^|/){}$", regex::escape(&open))) {
            Ok(regex) => regex,
            Err(_) => return open_error(StatusCode::BAD_REQUEST, "Invalid search term", &file_path, plain_error),
        };
        let results: Vec<&String> = files.iter().filter(|file| open_regex.is_match(file)).collect();
        if results.len() == 1 {
            return Ok(Redirect::permanent(&format!("/{}/{}", file_data.hash, utf8_percent_encode(results[0], REDIRECT_FILE_SET))).into_response());
        }
        if !results.is_empty() {
            return open_error(
                StatusCode::BAD_REQUEST,
                &format!("Filename is not unique: {}", open),
                &file_path,
                plain_error,
            );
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
                    Err(_) => return open_error(StatusCode::BAD_REQUEST, "Invalid search term", &file_path, plain_error),
                };
                let results: Vec<&String> = files.iter().filter(|file| same_type_regexp.is_match(file)).collect();
                if results.len() == 1 {
                    return Ok(Redirect::temporary(&format!("/{}/{}", file_data.hash, utf8_percent_encode(results[0], REDIRECT_FILE_SET))).into_response());
                }
            }
        }
        return open_error(StatusCode::NOT_FOUND, "No matching file", &file_path, plain_error);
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
            let results = results.into_iter().map(|file| IndexFile {
                path: file,
                ..Default::default()
            }).collect();
            let list_results = ListResults {
                all_link: true,
                domain: &state.options.domain,
                files: results,
                hash: file_data.hash,
                label: &format!("Files matching {} in", search),
                path: &file_path,
                subdomains: state.options.subdomains,
                title: base_filename.to_string(),
                ..Default::default()
            };
            return Ok((response.body(()).unwrap(), Html(list_results.render()?)).into_response());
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

    // Process files for the index (especially nested zips)
    // Because they're already sorted we can process them in order
    let mut results: Vec<IndexFile> = Vec::new();
    for file in files {
        if let Some(captures) = NESTED_ZIP_PATH.captures(&file) {
            let nested = captures.get(2).unwrap().as_str().to_string();
            results.last_mut().unwrap().nested.push(nested);
        }
        else {
            results.push(IndexFile {
                path: file.clone(),
                ..Default::default()
            });
        }
    }

    // Show the list of files
    let list_results = ListResults {
        domain: &state.options.domain,
        files: results,
        hash: file_data.hash,
        label: "Contents of",
        path: &file_path,
        start_html,
        subdomains: state.options.subdomains,
        title: base_filename.to_string(),
        ..Default::default()
    };
    Ok((response.body(()).unwrap(), Html(list_results.render()?)).into_response())
}

fn open_error(
    status: StatusCode,
    message: &str,
    file_path: &str,
    plain: bool,
) -> Result<Response, UnboxerError> {
    if plain {
        return Ok((status, message.to_string()).into_response());
    }

    // The index decodes both the query value and the archive URL in it.
    let path = file_path.replace('%', "%25");
    let index_url = format!("/?url=/if-archive/{}", utf8_percent_encode(&path, REDIRECT_FILE_SET));
    let page = OpenError { message, index_url };
    Ok((status, Html(page.render()?)).into_response())
}

#[derive(Template)]
#[template(path = "open_error.html")]
struct OpenError<'a> {
    message: &'a str,
    index_url: String,
}

#[derive(Template)]
#[template(path = "index.html")]
struct IndexResults {}

#[derive(Deserialize, Serialize)]
struct JSONResults {
    files: Vec<String>,
    hash: FileHash,
}

#[derive(Default, Template)]
#[template(path = "list.html")]
struct ListResults<'a> {
    all_link: bool,
    domain: &'a str,
    files: Vec<IndexFile>,
    hash: FileHash,
    label: &'a str,
    path: &'a str,
    start_html: Option<String>,
    subdomains: bool,
    title: String,
}

impl<'a> ListResults<'a> {
    pub fn canonical(&self) -> String {
        format!("//{}/?url=/if-archive/{}", self.domain, utf8_percent_encode(self.path, REDIRECT_FILE_SET))
    }

    pub fn make_url(&self, path: &str) -> String {
        let mut url = String::new();
        if self.subdomains && UNSAFE_FILES.is_match(path) {
            url.push_str(&format!("//{}.{}", self.hash, self.domain));
        }
        url.push_str(&format!("/{}/{}", self.hash, utf8_percent_encode(path, REDIRECT_FILE_SET)));
        url
    }
}

#[derive(Clone, Default)]
struct IndexFile {
    nested: Vec<String>,
    path: String,
}

#[derive(Template)]
#[template(path = "file.html")]
struct IndexFileResult<'a> {
    nested: &'a Vec<String>,
    path: &'a str,
    result: &'a ListResults<'a>,
}

impl<'a> IndexFileResult<'a> {
    pub fn url(&self) -> String {
        self.result.make_url(self.path)
    }

    pub fn url_nested(&self, nested: &str) -> String {
        self.result.make_url(&format!("{}/{}", self.path, nested))
    }
}

#[cfg(test)]
mod test {
    use axum_test::TestServer;
    use http::HeaderValue;
    use rstest::*;
    use serde_json::json;
    use crate::app::test::test_server;
    use super::*;

    const CACHE_CONTROL_YEAR: u32 = 31536000;
    const FILFRE_INDEX: &str = "/?url=/if-archive/infocom/interpreters/filfre/filfre.zip";

    pub mod index {
        use super::*;

        #[rstest]
        #[tokio::test]
        async fn homepage(#[future] test_server: TestServer) {
            test_server.await.get("/").await
                .assert_status_ok()
                .assert_header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                .assert_header(header::CACHE_CONTROL, "max-age=1")
                .assert_header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                .assert_text_contains("IF Archive Unboxing Service");
        }

        #[rstest]
        #[tokio::test]
        async fn basic(#[future] test_server: TestServer) {
            test_server.await.get(FILFRE_INDEX).await
                .assert_status_ok()
                .assert_header(header::CACHE_CONTROL, "max-age=1")
                .assert_header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                .assert_contains_header(header::ETAG)
                .assert_text_contains("filfre.exe");
        }

        #[rstest]
        #[tokio::test]
        async fn json(#[future] test_server: TestServer) {
            test_server.await.get("/?url=/if-archive/infocom/interpreters/filfre/filfre.zip&json").await
                .assert_status_ok()
                .assert_header(header::CACHE_CONTROL, "max-age=1")
                .assert_header(header::CONTENT_TYPE, "application/json")
                .assert_contains_header(header::ETAG)
                .assert_json(&json!({
                    "files": ["Filfre.html", "bass.dll", "beyzork.fon", "filfre.exe", "filfre.ico", "helpers.ini",
                        "unicode1.dat", "unicode2.dat", "unicode3.dat", "unicode4.dat", "verbs1.ini", "verbs2.ini"],
                    "hash": "0ia9p4q5q4",
                }));
        }

        #[rstest]
        #[tokio::test]
        async fn trims_url(#[future] test_server: TestServer) {
            test_server.await.get("/?url=+https://www.ifarchive.org/if-archive/infocom/interpreters/filfre/filfre.zip+").await
                .assert_status_ok()
                .assert_header(header::CACHE_CONTROL, "max-age=1")
                .assert_header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                .assert_contains_header(header::ETAG)
                .assert_text_contains("filfre.exe");
        }

        #[rstest]
        #[case::zoo("games/pc/spanish/zoo.zip", r#"<a href="/0impc5w62r/G%23ZOO.0">G#ZOO.0</a>"#)]
        #[case::a_womans_duty("games/ink/A+Woman's+Duty.zip", r#"<a href="//26kcyupiop.localhost/26kcyupiop/A%20Woman%27s%20Duty/index.html">A Woman&#39;s Duty/index.html</a>"#)]
        #[tokio::test]
        async fn encodes_url_unsafe_characters(#[future] test_server: TestServer, #[case] path: &str, #[case] link_html: &str) {
            test_server.await.get(&format!("/?url=/if-archive/{}", path)).await
                .assert_status_ok()
                .assert_header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                .assert_text_contains(link_html);
        }

        #[rstest]
        #[case::file("games/zcode/eliza.zip", vec![
            r#"<link rel="canonical" href="//localhost/?url=/if-archive/games/source/inform/eliza.zip">"#,
            r#"Contents of <a href="https://ifarchive.org/if-archive/games/source/inform/eliza.zip">games/source/inform/eliza.zip</a>"#
        ])]
        #[case::folder("interpreters-infocom-zcode/filfre/filfre.zip", vec![
            r#"<link rel="canonical" href="//localhost/?url=/if-archive/infocom/interpreters/filfre/filfre.zip">"#,
            r#"Contents of <a href="https://ifarchive.org/if-archive/infocom/interpreters/filfre/filfre.zip">infocom/interpreters/filfre/filfre.zip</a>"#
        ])]
        #[tokio::test]
        async fn symlinked(#[future] test_server: TestServer, #[case] path: &str, #[case] searches: Vec<&str>) {
            let response = test_server.await.get(&format!("/?url=/if-archive/{}", path)).await;
            response.assert_status_ok()
                .assert_header(header::CONTENT_TYPE, "text/html; charset=utf-8");
            for search in searches {
                response.assert_text_contains(search);
            }
        }
    }

    pub mod search {
        use super::*;

        #[rstest]
        #[tokio::test]
        async fn index_has_open_button(#[future] test_server: TestServer) {
            test_server.await.get(FILFRE_INDEX).await
                .assert_status_ok()
                .assert_header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                .assert_text_contains(r#"<button class="Button StartButton" type="submit">Open Filfre.html</button>"#);
        }

        #[rstest]
        #[tokio::test]
        async fn results(#[future] test_server: TestServer) {
            test_server.await.get("/?url=/if-archive/infocom/interpreters/filfre/filfre.zip&search=unicode").await
                .assert_status_ok()
                .assert_header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                .assert_text_contains("Files matching unicode in")
                .assert_text_contains("unicode1.dat")
                .assert_text_contains("See all files");
        }

        #[rstest]
        #[tokio::test]
        async fn json(#[future] test_server: TestServer) {
            test_server.await.get("/?url=/if-archive/infocom/interpreters/filfre/filfre.zip&search=unicode&json").await
                .assert_status_ok()
                .assert_header(header::CONTENT_TYPE, "application/json")
                .assert_json(&json!({
                    "files": ["unicode1.dat", "unicode2.dat", "unicode3.dat", "unicode4.dat"],
                    "hash": "0ia9p4q5q4",
                }));
        }
    }

    pub mod open {
        use super::*;

        #[rstest]
        #[case::exact("helpers.ini", StatusCode::PERMANENT_REDIRECT, "helpers.ini")]
        #[case::wrong_case("HELPERS.ini", StatusCode::PERMANENT_REDIRECT, "helpers.ini")]
        #[case::same_type("index.html", StatusCode::TEMPORARY_REDIRECT, "Filfre.html")]
        #[tokio::test]
        async fn open(#[future] test_server: TestServer, #[case] file: &str, #[case] expected_status: StatusCode, #[case] dest: &str) {
            test_server.await.get(&format!("{}&open={}", FILFRE_INDEX, file)).await
                .assert_status(expected_status)
                .assert_header(header::CACHE_CONTROL, "max-age=1")
                .assert_header(header::LOCATION, format!("/0ia9p4q5q4/{}", dest));
        }

        #[rstest]
        #[tokio::test]
        async fn unicode(#[future] test_server: TestServer) {
            test_server.await.get("/?url=/if-archive/games/zcode/russian/metamorpR.zip&open=Варианты%20Прохождения.txt").await
                .assert_status(StatusCode::PERMANENT_REDIRECT)
                .assert_header(header::LOCATION, "/1uocvi9esl/%D0%92%D0%B0%D1%80%D0%B8%D0%B0%D0%BD%D1%82%D1%8B%20%D0%9F%D1%80%D0%BE%D1%85%D0%BE%D0%B6%D0%B4%D0%B5%D0%BD%D0%B8%D1%8F.txt");
        }

        #[rstest]
        #[tokio::test]
        async fn takes_prescedence_over_etag(#[future] test_server: TestServer) {
            let test_server = test_server.await;
            let response_etag = test_server.get(FILFRE_INDEX).await.header(header::ETAG);
            test_server.get(&format!("{}&open=helpers.ini", FILFRE_INDEX))
                .add_header(header::IF_NONE_MATCH, response_etag).await
                .assert_status(StatusCode::PERMANENT_REDIRECT)
                .assert_header(header::CACHE_CONTROL, "max-age=1")
                .assert_header(header::LOCATION, format!("/0ia9p4q5q4/helpers.ini"));
        }
    }

    #[rstest]
    #[case::tar_gz("infocom/interpreters/fizmo/fizmo-0.6.1.tar.gz", vec!["fizmo-0.6.1/src/fizmo/fizmo.c"])]
    #[case::tar_gz_normalised_paths("games/pc/mansion-19.2.tar.gz", vec!["mansion-19.2", "mansion-19.2/COPYRIGHT",
        "mansion-19.2/Makefile", "mansion-19.2/README", "mansion-19.2/THANKS", "mansion-19.2/mansion.6",
        "mansion-19.2/mansion.c", "mansion-19.2/mansion.exe", "mansion-19.2/mansion.f", "mansion-19.2/mansion.h"])]
    #[allow(non_snake_case)]
    #[case::tar_Z("download-tools/unix/sciibin-3.1.tar.Z", vec!["sciibin.c"])]
    #[case::tgz("programming/editors/inform.xml.tgz", vec!["inform.xml"])]
    #[case::zip("infocom/interpreters/filfre/filfre.zip", vec!["filfre.exe"])]
    #[case::zip_nested("games/mini-comps/oneroom/orgc2002.zip", vec!["capsula.zip", "capsula.zip/!!__LEGGIMI__!!.htm"])]
    #[case::zip_windows_1251("games/zcode/russian/metamorpR.zip", vec!["Варианты Прохождения.txt", "Интерактивная Литература.pdf"])]
    #[tokio::test]
    async fn format(#[future] test_server: TestServer, #[case] path: &str, #[case] files: Vec<&str>) {
        let response = test_server.await.get(&format!("/?url=/if-archive/{}&json", path)).await;
        response.assert_status_ok()
            .assert_header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
            .assert_header(header::CACHE_CONTROL, "max-age=1")
            .assert_header(header::CONTENT_TYPE, "application/json")
            .assert_contains_header(header::ETAG);
        let json: JSONResults = response.json();
        for file in files {
            assert!(json.files.contains(&file.to_string()));
        }
    }

    #[rstest]
    #[case::does_match(true)]
    #[case::no_match(false)]
    #[tokio::test]
    async fn etag(#[future] test_server: TestServer, #[case] does_match: bool) {
        let test_server = test_server.await;
        let response_etag = test_server.get(FILFRE_INDEX).await.header(header::ETAG);
        let request_etag = if does_match {&response_etag} else {&HeaderValue::from_str("\"0:0\"").unwrap()};
        let expected_status = if does_match {StatusCode::NOT_MODIFIED} else {StatusCode::OK};
        let response = test_server.get(FILFRE_INDEX)
            .add_header(header::IF_NONE_MATCH, request_etag).await;
        response.assert_status(expected_status)
            .assert_header(header::CACHE_CONTROL, "max-age=1")
            .assert_header(header::ETAG, &response_etag);
        if does_match {
            response.assert_text("");
        }
    }

    #[rstest]
    #[case::plain(FILFRE_INDEX, FILFRE_INDEX)]
    #[case::spaces_and_apostrophe(
        "/?url=/if-archive/games/ink/A+Woman's+Duty.zip",
        "/?url=/if-archive/games/ink/A%20Woman%27s%20Duty.zip",
    )]
    #[tokio::test]
    async fn open_error_links_to_archive(
        #[future] test_server: TestServer,
        #[case] archive: &str,
        #[case] index_url: &str,
    ) {
        let test_server = test_server.await;
        test_server.get(&format!("{}&open=missing.file", archive)).await
            .assert_status(StatusCode::NOT_FOUND)
            .assert_header(header::CACHE_CONTROL, "max-age=1")
            .assert_header(header::CONTENT_TYPE, "text/html; charset=utf-8")
            .assert_text_contains("No matching file")
            .assert_text_contains(format!(r#"<a href="{}">See all files</a>"#, index_url));
        test_server.get(index_url).await.assert_status_ok();
    }

    #[rstest]
    #[case::wrong_domain("https://iplayif.com/fake/file.zip", StatusCode::BAD_REQUEST, CACHE_CONTROL_YEAR, "we don't support files from outside the IF Archive")]
    #[case::bad_path("/infocom/interpreters/filfre/filfre.zip", StatusCode::FORBIDDEN, CACHE_CONTROL_YEAR, "we don't support files outside the if-archive tree")]
    #[case::no_file("/if-archive/fake/file.zip", StatusCode::NOT_FOUND, 1, "Unknown file")]
    #[case::open_no_file_json("/if-archive/infocom/interpreters/filfre/filfre.zip&open=README&json=1", StatusCode::NOT_FOUND, 1, "No matching file")]
    #[tokio::test]
    async fn error(#[future] test_server: TestServer, #[case] url: &str, #[case] status_code: StatusCode, #[case] cache_control: u32, #[case] msg: &str) {
        test_server.await.get(&format!("/?url={}", url)).await
            .assert_status(status_code)
            .assert_header(header::CACHE_CONTROL, format!("max-age={}", cache_control))
            .assert_header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
            .assert_text_contains(msg);
    }
}