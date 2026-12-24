/*

IF Archive mock server
======================

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

#![forbid(unsafe_code)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Query, Request, State};
use axum::{middleware, Router};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use handlebars::Handlebars;
use http::{header, StatusCode};
use serde::{Deserialize, Serialize};
use smart_default::SmartDefault;
use tower_http::services::ServeDir;

#[tokio::main]
async fn main() {
    let mut handlebars = Handlebars::new();
    handlebars.set_strict_mode(true);
    handlebars.register_template_string("master_index", include_str!("Master-Index.hbs")).unwrap();

    let state = Arc::new(Mutex::new(MockServerState{
        templates: Arc::new(handlebars),
        ..Default::default()
    }));

    let app = Router::new()
        .route("/configure", get(configure))
        .route("/indexes/Master-Index.xml", get(master_index))
        .nest_service("/if-archive", ServeDir::new("/home/static"))
        .layer(middleware::from_fn_with_state(state.clone(), mock_server_middleware))
        .with_state(state);

    println!("Starting IF Archive Unboxing server on port 81");
    let listener = tokio::net::TcpListener::bind("0.0.0.0:81").await.unwrap();
    axum::serve(listener, app).await.unwrap();
}

#[derive(Serialize, SmartDefault)]
pub struct MockServerState<'a> {
    #[serde(skip_serializing)]
    templates: Arc<Handlebars<'a>>,

    #[default = 1359025672]
    filfre_rawdate: u64,
    #[default = true]
    fizmo_exists: bool,
    internal_server_error: bool,
    master_index_etag: u64,
    sleep: u64,
}
type MockServerStateShared<'a> = Arc<Mutex<MockServerState<'a>>>;

async fn mock_server_middleware(
    State(state): State<MockServerStateShared<'_>>,
    request: Request,
    next: middleware::Next
) -> Response {
    let url = request.uri().to_string();

    let response = next.run(request).await;

    if !url.starts_with("/configure") {
        let (fizmo_exists, internal_server_error, sleep) = {
            let state = state.lock().unwrap();
            (state.fizmo_exists, state.internal_server_error, state.sleep)
        };

        if !fizmo_exists && url == "/if-archive/infocom/interpreters/fizmo/fizmo-0.6.1.tar.gz" {
            return (StatusCode::NOT_FOUND).into_response();
        }

        if internal_server_error {
            return (StatusCode::INTERNAL_SERVER_ERROR).into_response();
        }

        if sleep > 0 {
            tokio::time::sleep(Duration::from_millis(sleep)).await;
        }
    }

    response
}

#[derive(Deserialize)]
struct RecheckQuery {
    op: String,
    val: u64,
}

async fn configure(
    Query(query): Query<RecheckQuery>,
    State(state): State<MockServerStateShared<'_>>,
) -> Response {
    let mut state = state.lock().unwrap();
    match query.op.as_str() {
        "filfre_rawdate" => state.filfre_rawdate = query.val,
        "fizmo_exists" => state.fizmo_exists = query.val != 0,
        "internal_server_error" => state.internal_server_error = query.val != 0,
        "master_index_etag" => state.master_index_etag = query.val,
        "sleep" => state.sleep = query.val,
        _ => return (StatusCode::BAD_REQUEST, "Unknown operation").into_response(),
    }
    (StatusCode::OK, "Ok").into_response()
}

/** Master-Index.xml generated through a template */
async fn master_index(
    State(state): State<MockServerStateShared<'_>>,
    request: Request<Body>,
) -> Response {
    let state = state.lock().unwrap();

    // Check for an ETag
    let etag = format!("\"{}\"", state.master_index_etag);
    if request.headers().get(header::IF_NONE_MATCH).is_some_and(|value| value == &etag) {
        return (StatusCode::NOT_MODIFIED, [(header::ETAG, etag)]).into_response()
    }

    (
        StatusCode::OK,
        [(header::ETAG, header::HeaderValue::from_str(&format!("\"{}\"", state.master_index_etag)).unwrap())],
        state.templates.render("master_index", &*state).unwrap(),
    ).into_response()
}