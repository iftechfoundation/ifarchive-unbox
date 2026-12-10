/*

Process the IF Archive's index
==============================

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

use std::error::Error;
use std::fmt::{self, Display, Formatter};

use futures::StreamExt;
use radix_fmt::radix_36;
use reqwest::Client;
use reqwest::header::ETAG;
use tokio::fs::{self, File};
use tokio::io::{AsyncWriteExt, BufWriter};

use super::*;

const INDEX_ETAG_PATH: &str = "data/archive-etag.txt";
const INDEX_XML_PATH: &str = "data/Master-Index.xml";

/** A hash representing a single file from the IF Archive */
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct FileHash(u64);

impl Display for FileHash {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        write!(f, "{:0>10}", radix_36(self.0))
    }
}

pub struct ArchiveIndex {
    client: Client,
    etag: String,
    options: UnboxerOptions,
}

impl ArchiveIndex {
    pub async fn new(options: &UnboxerOptions, client: &Client) -> Result<Self, Box<dyn Error>> {
        let mut etag: String = String::new();

        // Check if we have a saved copy of the index, and if it's out of date
        if fs::try_exists(INDEX_XML_PATH).await? && fs::try_exists(INDEX_ETAG_PATH).await? {
            etag = fs::read_to_string(INDEX_ETAG_PATH).await?;
        }

        let mut index = ArchiveIndex {
            client: client.clone(),
            etag,
            options: options.clone(),
        };

        index.check_for_updates(true).await?;

        Ok(index)
    }

    /** Check if the IF Archive's Master-Index.xml has been updated */
    async fn check_for_updates(&mut self, force_parse: bool) -> Result<(), Box<dyn Error>> {
        // Make a HEAD request to Master-Index.xml
        let response = self.client.head(&self.options.index.index_url).send().await?;
        let new_etag = response.headers().get(ETAG).expect("Master-Index.xml had no ETAG header")
            .to_str().expect("Master-Index.xml ETAG header is not safe ASCII");

        // Download Master-Index.xml if it has changed
        let etag_changed = new_etag != self.etag;
        if etag_changed {
            println!("ArchiveIndex: Master-Index.xml has changed! Updating the index");
            let file = File::create(INDEX_XML_PATH).await?;
            let mut writer = BufWriter::new(file);
            let response = self.client.get(&self.options.index.index_url).send().await?;
            let mut stream = response.bytes_stream();
            while let Some(chunk) = stream.next().await {
                tokio::io::copy(&mut chunk?.as_ref(), &mut writer).await?;
            }
            writer.flush().await?;

            // Write the etag file too
            fs::write(INDEX_ETAG_PATH, new_etag).await?;
        }

        // Update the index
        if etag_changed || force_parse {
            
        }

        Ok(())
    }
}