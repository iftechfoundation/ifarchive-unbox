/*

IF Archive Unboxing server file cache
=====================================

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

use std::error::Error;
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};

use ahash::{AHashMap, RandomState};
use clru::{CLruCache, CLruCacheConfig, WeightScale};
use futures::future::{BoxFuture, FutureExt, Shared};
use reqwest::Client;
use tokio::fs;

use super::*;

const ARCHIVE_URL: &str = "https://ifarchive.org/if-archive/";
const CACHE_FOLDER: &str = "data/cache/";

pub type ZipCacheShared = Arc<ZipCache>;

pub struct ZipCache {
    archive_index: ArchiveIndexShared,
    client: Client,

    pub cache: Mutex<CLruCache<FileHash, ZipFile, RandomState, ZipFileScale>>,
    pub pending_downloads: Mutex<AHashMap<FileHash, Shared<BoxFuture<'static, Result<ZipFile, UnboxerError>>>>>,
}

impl ZipCache {
    pub async fn new(archive_index: &ArchiveIndexShared, client: &Client, options: &UnboxerOptions) -> Result<ZipCacheShared, Box<dyn Error>> {
        // Empty an old cache directory by deleting and recreating it
        fs::remove_dir_all(CACHE_FOLDER).await?;
        fs::create_dir(CACHE_FOLDER).await?;

        let cache = Self {
            archive_index: archive_index.clone(),
            cache: Mutex::new(CLruCache::with_config(
                CLruCacheConfig::new(NonZeroUsize::new(options.cache.max_size).unwrap())
                .with_hasher(RandomState::new())
                .with_scale(ZipFileScale),
            )),
            client: client.clone(),
            pending_downloads: Mutex::new(AHashMap::new()),
        };

        Ok(Arc::new(cache))
    }

    /** Get a zip file out of the cache */
    pub async fn get(self: ZipCacheShared, hash: FileHash) -> Result<ZipFile, UnboxerError> {
        // Do we already have the zip in the cache?
        if let Some(file) = self.cache.lock()?.get(&hash).cloned() {
            return Ok(file);
        }

        // Is there a pending download?
        if let Some(file) = { self.pending_downloads.lock()?.get(&hash).cloned() } {
            return file.await
        }

        // Download now
        let download = self.clone().download(hash);
        let shared = download.boxed().shared();
        self.pending_downloads.lock()?.insert(hash, shared.clone());

        shared.await
    }

    async fn download(self: ZipCacheShared, hash: FileHash) -> Result<ZipFile, UnboxerError> {
        // Get data for this hash
        let file_data = self.archive_index.read()?.hash_to_file.get(&hash).unwrap().clone();
        // Download the file
        let url = format!("{}{}", ARCHIVE_URL, file_data.path);
        let path = format!("{}{}", CACHE_FOLDER, hash);
        download_to_file(&self.client, &url, &path).await?;

        

        todo!()
    }
}

pub struct ZipFileScale;
impl WeightScale<FileHash, ZipFile> for ZipFileScale {
    fn weight(&self, _key: &FileHash, value: &ZipFile) -> usize {
        value.length
    }
}

pub type ZipFile = Arc<ZipFileInner>;

pub struct ZipFileInner {
    length: usize,
}