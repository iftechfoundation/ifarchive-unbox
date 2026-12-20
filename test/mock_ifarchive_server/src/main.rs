/*

IF Archive mock server
======================

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

#![forbid(unsafe_code)]

use axum::Router;
use tower_http::services::{ServeDir, ServeFile};

#[tokio::main]
async fn main() {
    let app = Router::new()
        .nest_service("/indexes/Master-Index.xml", ServeFile::new("/home/static/Master-Index.xml"))
        .nest_service("/if-archive", ServeDir::new("/home/static"));

    println!("Starting IF Archive Unboxing server on port 81");
    let listener = tokio::net::TcpListener::bind("0.0.0.0:81").await.unwrap();
    axum::serve(listener, app).await.unwrap();
}