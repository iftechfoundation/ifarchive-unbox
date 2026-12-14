/*

IF Archive Unboxing server file cache
=====================================

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

use std::error::Error;
use std::io::Read;
use std::num::NonZeroUsize;
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex};

use ahash::{AHashMap, RandomState};
use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use clru::{CLruCache, CLruCacheConfig, WeightScale};
use enum_dispatch::enum_dispatch;
use futures::future::{BoxFuture, FutureExt, Shared};
use reqwest::Client;
use tokio::fs::{self, File};
use tokio::sync::mpsc;
use tokio::task;
use tokio_stream::wrappers::ReceiverStream;
use zip::read::Config;
use zip::unstable::format::flags::ZipFlags;
use zip::unstable::read::ZipIterable;

use super::*;

const ARCHIVE_URL: &str = "https://ifarchive.org/if-archive/";
const BUFFER_SIZE: usize = 32768;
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

    pub fn len(&self) -> usize {
        self.cache.lock().unwrap().len()
    }

    async fn download(self: ZipCacheShared, hash: FileHash) -> Result<ZipFile, UnboxerError> {
        // Get data for this hash
        let file_data = self.archive_index.read()?.hash_to_file.get(&hash).unwrap().clone();
        // Download the file
        let url = format!("{}{}", ARCHIVE_URL, file_data.path);
        let path = format!("{}{}", CACHE_FOLDER, hash);
        download_to_file(&self.client, &url, &path).await?;

        // Create a ZipFileInner, which will handle processing the downloaded file
        let zipfile = ZipFileInner::new(file_data, &path).await?;

        // Add this zipfile into the cache
        let zipfile = Arc::new(zipfile);
        let _ = self.cache.lock()?.put_with_weight(hash, zipfile.clone());

        Ok(zipfile)
    }
}

pub struct ZipFileScale;
impl WeightScale<FileHash, ZipFile> for ZipFileScale {
    fn weight(&self, _key: &FileHash, value: &ZipFile) -> usize {
        value.length as usize
    }
}

pub type ZipFile = Arc<ZipFileInner>;

#[enum_dispatch]
pub enum ZipFileInner {
    TarGz(ZipFileTarGz),
    Zip(ZipFileZip),
}
pub struct ZipFileTarGz (ZipFileInnerData);
pub struct ZipFileZip (ZipFileInnerData);

#[enum_dispatch(ZipFileInner)]
pub trait ZipFileData {
    /** Fill in the contents (list of containing files) for this zip */
    async fn fill_contents(&mut self, file: File) -> Result<(), UnboxerError>;
    /** Extract a file from a zip, returning a Vec */
    async fn get_file_all(&self, path: String, raw_name: Box<[u8]>) -> Result<Vec<u8>, UnboxerError>;
    /** Extract a file from a zip, as a stream */
    async fn get_file_stream(&self, path: String, raw_name: Box<[u8]>) ->  Result<ReceiverStream<Result<Vec<u8>, UnboxerError>>, UnboxerError>;
    /** Extract a file from a zip, up to max_length */
    async fn get_file_vec(&self, path: String, raw_name: Box<[u8]>, max_length: usize) -> Result<Vec<u8>, UnboxerError>;
}

#[derive(Debug, Default)]
pub struct ZipFileInnerData {
    /** A hash of normalised file names to raw names */
    pub contents: Arc<AHashMap<String, Box<[u8]>>>,
    pub length: u64,
    /** The path of this file in the file system (ie, the hash without file extension) */
    path: String,
}

impl ZipFileInner {
    async fn new(file_data: ArchiveIndexFileData, path: &str) -> Result<Self, UnboxerError> {
        // Create a ZipFileInner
        let mut zipfile = if file_data.path.to_lowercase().ends_with(".zip") {
            ZipFileInner::Zip(ZipFileZip (ZipFileInnerData::default()))
        }
        else {
            ZipFileInner::TarGz(ZipFileTarGz (ZipFileInnerData::default()))
        };
        zipfile.path = path.to_string();

        // Update the file's date
        let file = File::open(path).await?;
        file.set_modified(file_data.timestamp).await?;

        // Set the file's length
        zipfile.length = file.metadata().await?.len();

        // Fill in the contents
        zipfile.fill_contents(file).await?;

        Ok(zipfile)
    }

    /** Try to detect the encoding of a file from this zip */
    pub async fn detect_text_encoding(&self, path: String, raw_name: Box<[u8]>) -> Result<String, UnboxerError> {
        let data = self.get_file_vec(path, raw_name, 1_000_000).await?;
        let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
        detector.feed(&data, true);
        let encoding = detector.guess(None, Utf8Detection::Deny);
        Ok(encoding.name().to_string())
    }
}

impl ZipFileData for ZipFileTarGz {
    async fn fill_contents(&mut self, _file: File) -> Result<(), UnboxerError> {
        todo!()
    }

    async fn get_file_all(&self, _path: String, _raw_name: Box<[u8]>) -> Result<Vec<u8>, UnboxerError> {
        todo!()
    }

    async fn get_file_stream(&self, _path: String, _raw_name: Box<[u8]>) ->  Result<ReceiverStream<Result<Vec<u8>, UnboxerError>>, UnboxerError> {
        todo!()
    }

    async fn get_file_vec(&self, _path: String, _raw_name: Box<[u8]>, _max_length: usize) -> Result<Vec<u8>, UnboxerError> {
        todo!()
    }
}

impl ZipFileData for ZipFileZip {
    async fn fill_contents(&mut self, file: File) -> Result<(), UnboxerError> {
        let file = file.into_std().await;
        let contents = task::spawn_blocking(move || -> Result<Vec<(String, Box<[u8]>)>, UnboxerError> {
            let mut contents: Vec<(String, Box<[u8]>)> = Vec::new();
            let mut raw_contents: Vec<u8> = Vec::new();
            let mut archive = ZipIterable::try_new(file, Config::default())?;
            for entry in archive.files()? {
                let entry = entry?;
                if entry.is_file() {
                    // Add UTF8 names directly to the contents list
                    if entry.flags().matching(ZipFlags::LanguageEncoding) {
                        if let Some(path) = entry.enclosed_name() {
                            contents.push((path.into_string().expect("zip file had invalid unicode"), Box::from(entry.name_raw())));
                        }
                    }
                    // Otherwise store the names and try to detect their encoding together
                    else {
                        raw_contents.extend(entry.name_raw());
                        raw_contents.extend("\n".as_bytes())
                    }
                }
            }
            // Now try to guess the encoding
            if !raw_contents.is_empty() {
                let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
                let non_ascii = detector.feed(raw_contents.as_slice(), true);
                let encoding = non_ascii.then(|| detector.guess(None, Utf8Detection::Deny));
                // Go through the files again
                for entry in archive.files()? {
                    let entry = entry?;
                    if entry.is_file() {
                        // This time we want non-UTF8 files
                        if !entry.flags().matching(ZipFlags::LanguageEncoding) {
                            match encoding {
                                // Decode using encoding_rs
                                Some(encoding) => {
                                    contents.push((encoding.decode(entry.name_raw()).0.to_string(), Box::from(entry.name_raw())));
                                },
                                // Or just send the original if it was ASCII only
                                None => {
                                    if let Some(path) = entry.enclosed_name() {
                                        contents.push((path.into_string().expect("zip file had invalid unicode"), Box::from(entry.name_raw())));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Ok(contents)
        }).await??;
        self.contents = Arc::new(AHashMap::from_iter(contents));
        Ok(())
    }

    async fn get_file_all(&self, path: String, raw_name: Box<[u8]>) -> Result<Vec<u8>, UnboxerError> {
        let file = File::open(&self.path).await?.into_std().await;
        task::spawn_blocking(move || {
            let mut archive = zip::ZipArchive::new(file).unwrap();
            // We want to use raw names to handle legacy non-UTF8 filenames, but it's broken
            // https://github.com/zip-rs/zip2/issues/1398
            //let mut file = archive.by_name_raw(&raw_name)?;
            let mut file = archive.by_name(&path)?;
            let mut vec = Vec::new();
            file.read_to_end(&mut vec)?;
            Ok(vec)
        }).await?
    }

    async fn get_file_stream(&self, path: String, raw_name: Box<[u8]>) -> Result<ReceiverStream<Result<Vec<u8>, UnboxerError>>, UnboxerError> {
        let file = File::open(&self.path).await?.into_std().await;
        let (tx, rx) = mpsc::channel::<Result<Vec<u8>, UnboxerError>>(32);
        task::spawn_blocking(move || {
            let mut archive = zip::ZipArchive::new(file).unwrap();
            //let mut file = match archive.by_name_raw(&raw_name) {
            let mut file = match archive.by_name(&path) {
                Ok(file) => file,
                Err(err) => {
                    let _ = tx.blocking_send(Err(err.into()));
                    return;
                },
            };
            loop {
                let mut buf: Box<[u8]> = Box::new([0; BUFFER_SIZE]);
                let read = match file.read(&mut buf) {
                    Ok(count) => count,
                    Err(err) => {
                        let _ = tx.blocking_send(Err(err.into()));
                        return;
                    },
                };
                if read == 0 {
                    return;
                }
                let mut vec = Vec::from(buf);
                vec.truncate(read);
                vec.shrink_to_fit();
                let _ = tx.blocking_send(Ok(vec));
            }
        });
        let stream = ReceiverStream::new(rx);
        Ok(stream)
    }

    async fn get_file_vec(&self, path: String, raw_name: Box<[u8]>, max_length: usize) -> Result<Vec<u8>, UnboxerError> {
        let file = File::open(&self.path).await?.into_std().await;
        task::spawn_blocking(move || {
            let mut archive = zip::ZipArchive::new(file).unwrap();
            //let mut file = archive.by_name_raw(&raw_name)?;
            let mut file = archive.by_name(&path)?;
            let vec: Vec<u8> = std::iter::repeat(0).take(max_length).collect();
            let mut buf = vec.into_boxed_slice();
            let read = file.read(&mut buf)?;
            let mut vec = Vec::from(buf);
            vec.truncate(read);
            vec.shrink_to_fit();
            Ok(vec)
        }).await?
    }
}

impl Deref for ZipFileInner {
    type Target = ZipFileInnerData;
    fn deref(&self) -> &Self::Target {
        match self {
            ZipFileInner::TarGz(inner) => &inner.0,
            ZipFileInner::Zip(inner) => &inner.0,
        }
    }
}
impl DerefMut for ZipFileInner {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            ZipFileInner::TarGz(inner) => &mut inner.0,
            ZipFileInner::Zip(inner) => &mut inner.0,
        }
    }
}

impl Deref for ZipFileTarGz {
    type Target = ZipFileInnerData;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl DerefMut for ZipFileTarGz {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Deref for ZipFileZip {
    type Target = ZipFileInnerData;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl DerefMut for ZipFileZip {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}