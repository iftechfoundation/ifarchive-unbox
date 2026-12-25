/*

IF Archive Unboxing server
==========================

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

mod extract;
mod index;

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::{Form, middleware, Router};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use handlebars::Handlebars;
use http::{header, Method, StatusCode};
use http::uri::Authority;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC};
use serde::{Deserialize, Serialize};
use tower::ServiceBuilder;
use tower_http::{compression, cors};

use crate::*;

/** A AsciiSet for redirects */
pub const REDIRECT_FILE_SET: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'/');

#[derive(Clone)]
pub struct UnboxerAppState<'a> {
    archive_index: ArchiveIndex,
    cache: ZipCache,
    options: UnboxerOptions,
    subdomains_count: usize,
    templates: Arc<Handlebars<'a>>,
}

pub fn setup_router(archive_index: &ArchiveIndex, cache: &ZipCache, options: &UnboxerOptions) -> Router {
    let authority = Authority::from_maybe_shared(options.domain.clone()).expect("bad domain");
    let app = UnboxerAppState {
        archive_index: archive_index.clone(),
        cache: cache.clone(),
        options: options.clone(),
        subdomains_count: authority.host().split(".").count(),
        templates: Arc::new(setup_templates()),
    };

    let cache_control = header::HeaderValue::from_str(&format!("max-age={}", options.cache.max_age)).unwrap();
    Router::new()
        .route("/", get(index::index))
        .route("/", post(recheck_index))
        .route("/{hash}/{*path}", get(extract::extract_file))
        .route("/status", get(status))
        .with_state(app)
        .layer(
            ServiceBuilder::new()
                .layer(cors::CorsLayer::new()
                    .allow_methods([Method::GET, Method::POST])
                    .allow_origin(cors::Any)
                )
                .layer(compression::CompressionLayer::new())
                .layer(middleware::from_fn_with_state(cache_control, unboxer_middleware))
        )
}

#[derive(Deserialize)]
struct RecheckQuery {
    recheck_index: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct RecheckForm {
    key: Option<String>,
}

async fn recheck_index(
    Query(query): Query<RecheckQuery>,
    State(state): State<UnboxerAppState<'_>>,
    Form(form): Form<RecheckForm>,
) -> Result<Response, UnboxerError> {
    if query.recheck_index.is_none() || form.key.is_none() {
        return Ok((StatusCode::BAD_REQUEST, "Invalid request").into_response());
    }
    let key = state.options.index.recheck_key;
    if !key.is_empty() {
        if Some(key) != form.key {
            return Ok((StatusCode::UNAUTHORIZED, "Secret key does not match").into_response());
        }
    }
    else {
        return Ok((StatusCode::UNAUTHORIZED, "Rechecking is disabled").into_response());
    }
    let updated = state.archive_index.check_for_updates(false).await?;
    Ok((StatusCode::OK, if updated {"Index updated"} else {"Index unchanged"}).into_response())
}

async fn status(
    State(state): State<UnboxerAppState<'_>>,
) -> Result<Response, UnboxerError> {
    Ok((
        StatusCode::OK,
        [(header::CACHE_CONTROL, "private, no-cache, no-store")],
        Json::from(StatusResults {
            cache_entries: state.cache.len(),
            index_files: state.archive_index.read()?.hash_to_file.len(),
            status: "ok".into(),
        })
    ).into_response())
}

#[derive(Deserialize, Serialize)]
struct StatusResults {
    cache_entries: usize,
    index_files: usize,
    status: String,
}

pub fn error_cache_year(status: StatusCode, message: &'static str) -> Result<Response, UnboxerError> {
    Ok((
        status,
        [(header::CACHE_CONTROL, "max-age=31536000")],
        message,
    ).into_response())
}

async fn unboxer_middleware(
    State(cache_control): State<header::HeaderValue>,
    request: axum::extract::Request,
    next: middleware::Next,
) -> Response {
    let mut response = next.run(request).await;
    let default_age = if response.status().is_server_error() {
        header::HeaderValue::from_static("max-age=0")
    } else {
        cache_control
    };
    response.headers_mut().entry(header::CACHE_CONTROL).or_insert(default_age);
    response
}

#[cfg(test)]
pub mod test {
    use axum_test::TestServer;
    use rstest::*;
    use tokio::sync::OnceCell;
    use crate::archive_index::test::test_archive_index_static;
    use crate::cache::test::test_zip_cache;
    use super::*;

    static TEST_APP: OnceCell<Router> = OnceCell::const_new();

    /** A test app based on local files */
    #[fixture]
    pub async fn test_server(test_archive_index_static: ArchiveIndex, #[future] test_zip_cache: ZipCache) -> TestServer {
        let router = TEST_APP.get_or_init(async || {
            setup_router(&test_archive_index_static, &test_zip_cache.await, &UnboxerOptions {
                domain: String::from("localhost"),
                index: UnboxerOptionsIndex {
                    recheck_key: String::from("key"),
                    ..Default::default()
                },
                ..Default::default()
            })
        }).await.clone();
        TestServer::new(router)
    }

    #[rstest]
    #[tokio::test]
    async fn status(#[future] test_server: TestServer) {
        let response = test_server.await.get("/status").await;
        response.assert_status_ok()
            .assert_header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
            .assert_header(header::CACHE_CONTROL, "private, no-cache, no-store")
            .assert_header(header::CONTENT_TYPE, "application/json");
        let json: StatusResults = response.json();
        assert!(json.status == "ok");
    }

    mod error {
        use super::*;

        #[rstest]
        #[tokio::test]
        async fn recheck_index_no_key(#[future] test_server: TestServer) {
            test_server.await.post("/?recheck_index")
                .form(&()).await
                .assert_status_bad_request()
                .assert_header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
                .assert_text_contains("Invalid request");
        }

        #[rstest]
        #[tokio::test]
        async fn recheck_index_wrong_key(#[future] test_server: TestServer) {
            test_server.await.post("/?recheck_index")
                .form(&RecheckForm { key: Some(String::from("badkey")) }).await
                .assert_status_unauthorized()
                .assert_header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
                .assert_text_contains("Secret key does not match");
        }
    }
}