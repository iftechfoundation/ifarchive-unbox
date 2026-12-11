/*

IF Archive Unboxing server
==========================

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

#![forbid(unsafe_code)]

use reqwest::Client;

mod archive_index;
mod common;
mod options;

use archive_index::*;
use common::*;
use options::*;

#[tokio::main]
async fn main() {
    let options = options::load_options_from_file().unwrap();

    let client = Client::new();

    let _archive_index = ArchiveIndex::new(&options, &client).await.unwrap();
}