/*

IF Archive mock server
======================

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

#![forbid(unsafe_code)]

use std::sync::{Arc, Mutex};

use axum::extract::{Query, Request, State};
use axum::{middleware, Router};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use http::{header, StatusCode};
use serde::Deserialize;
use tower_http::services::{ServeDir, ServeFile};

#[tokio::main]
async fn main() {
    let state = Arc::new(Mutex::new(MockServerState::default()));

    let app = Router::new()
        .route("/configure", get(configure))
        .nest_service("/indexes/Master-Index.xml", ServeFile::new("/home/static/Master-Index.xml"))
        .nest_service("/if-archive", ServeDir::new("/home/static"))
        .layer(middleware::from_fn_with_state(state.clone(), mock_server_middleware))
        .with_state(state);

    println!("Starting IF Archive Unboxing server on port 81");
    let listener = tokio::net::TcpListener::bind("0.0.0.0:81").await.unwrap();
    axum::serve(listener, app).await.unwrap();
}

#[derive(Default)]
pub struct MockServerState {
    internal_server_error: bool,
    master_index_etag: i32,
}
type MockServerStateShared = Arc<Mutex<MockServerState>>;

async fn mock_server_middleware(
    State(state): State<MockServerStateShared>,
    request: Request,
    next: middleware::Next
) -> Response {
    let url = request.uri().to_string();

    if !url.starts_with("/configure") {
        let state = state.lock().unwrap();

        if state.internal_server_error {
            return (StatusCode::INTERNAL_SERVER_ERROR).into_response();
        }
    }

    let mut response = next.run(request).await;

    if !url.starts_with("/configure") {
        let state = state.lock().unwrap();

        if url == "/indexes/Master-Index.xml" {
            let headers = response.headers_mut();
            headers.insert(header::ETAG, header::HeaderValue::from_str(&format!("\"{}\"", state.master_index_etag)).unwrap());
        }
    }

    response
}

#[derive(Deserialize)]
struct RecheckQuery {
    op: String,
    val: i32,
}

async fn configure(
    Query(query): Query<RecheckQuery>,
    State(state): State<MockServerStateShared>,
) -> impl IntoResponse {
    let mut state = state.lock().unwrap();
    match query.op.as_str() {
        "internal_server_error" => state.internal_server_error = query.val != 0,
        "master_index_etag" => state.master_index_etag = query.val,
        _ => return (StatusCode::BAD_REQUEST, "Unknown operation").into_response(),
    }
    (StatusCode::OK, "Ok").into_response()
}