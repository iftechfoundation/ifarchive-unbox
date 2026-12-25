/*

IF Archive Unboxing server
==========================

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

#![forbid(unsafe_code)]

mod app;
mod archive_index;
mod cache;
mod common;
mod options;
mod templates;

use app::*;
use archive_index::*;
use cache::*;
use common::*;
use options::*;
use templates::*;

#[tokio::main]
async fn main() {
    let options = options::load_options_from_file().unwrap();
    if options.domain.is_empty() {
        panic!("The domain option must be specified");
    }

    let client = reqwest::Client::new();

    let archive_index = ArchiveIndex::new(&client, &options).await.unwrap();

    let cache = ZipCache::new(&archive_index, &client, &options).await.unwrap();

    let app = setup_router(&archive_index, &cache, &options);

    let port: u32 = std::env::var("PORT").map_or(8080, |port| port.parse().expect("PORT was not a number"));
    println!("Starting IF Archive Unboxing server on port {}", port);
    let listener = tokio::net::TcpListener::bind(format!("0.0.0.0:{}", port)).await.unwrap();
    axum::serve(listener, app).await.unwrap();
}