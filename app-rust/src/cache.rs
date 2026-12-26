/*

IF Archive Unboxing server file cache
=====================================

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

use std::error::Error;
use std::fs::File as StdFile;
use std::io::Read;
use std::num::NonZeroUsize;
use std::ops::{Deref, DerefMut};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use ahash::{AHashMap, RandomState};
use async_compression::tokio::bufread::GzipDecoder;
use async_tar::{Archive, Entry};
use axum::body::Body;
use camino::Utf8Path;
use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use clru::{CLruCache, CLruCacheConfig, WeightScale};
use enum_dispatch::enum_dispatch;
use futures::future::{BoxFuture, FutureExt, Shared};
use futures::StreamExt;
use reqwest::Client;
use tokio::fs::{self, File};
use tokio::io::{AsyncRead, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio::task;
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::io::ReaderStream;
use zip::read::Config;
use zip::unstable::format::flags::ZipFlags;
use zip::unstable::read::ZipIterable;

use super::*;

const BUFFER_SIZE: usize = 32768;
const CACHE_FOLDER: &str = "data/cache";

#[derive(Debug, Default)]
enum ArchiveType {
    #[default]
    GZip,
    Lzw,
    Zip,
}

#[derive(Clone)]
pub struct ZipCache(Arc<Mutex<ZipCacheInner>>);

pub struct ZipCacheInner {
    archive_index: ArchiveIndex,
    archive_url: String,
    cache: CLruCache<FileHash, ZipFile, RandomState, ZipFileScale>,
    cache_folder: String,
    client: Client,
    download_counter: u32,
    pending_downloads: AHashMap<FileHash, SharedFutureZipFile>,
}
type SharedFutureZipFile = Shared<BoxFuture<'static, Result<ZipFile, UnboxerError>>>;

impl ZipCache {
    pub async fn new(archive_index: &ArchiveIndex, client: &Client, options: &UnboxerOptions) -> Result<ZipCache, Box<dyn Error>> {
        // Empty an old cache directory by deleting and recreating it
        let _ = fs::remove_dir_all(CACHE_FOLDER).await;
        fs::create_dir(CACHE_FOLDER).await?;
        Ok(Self::new_in(archive_index, client, options, CACHE_FOLDER))
    }

    fn new_in(archive_index: &ArchiveIndex, client: &Client, options: &UnboxerOptions, cache_folder: &str) -> Self {
        let cache = ZipCache(Arc::new(Mutex::new(ZipCacheInner {
            archive_index: archive_index.clone(),
            archive_url: options.archive_url.clone(),
            cache: CLruCache::with_config(
                CLruCacheConfig::new(NonZeroUsize::new(options.cache.max_size).unwrap())
                .with_hasher(RandomState::new())
                .with_scale(ZipFileScale),
            ),
            cache_folder: cache_folder.into(),
            client: client.clone(),
            download_counter: 0,
            pending_downloads: AHashMap::new(),
        })));

        // Set up a callback for when the IF Archive's index has been updated
        let cache_for_callback = cache.clone();
        archive_index.set_callback(Box::new(move |files: &ArchiveIndexHashToFile| {
            cache_for_callback.update_from_index(files);
        }));

        cache
    }

    /** Get a zip file out of the cache */
    pub async fn get(&self, hash: FileHash) -> Result<ZipFile, UnboxerError> {
        // Lock the mutex within a block so that we can atomically check the cache and pending downloads, or start a download
        let pending = {
            let mut self_locked = self.lock()?;

            // Do we already have the zip in the cache?
            if let Some(file) = self_locked.cache.get(&hash) {
                return Ok(file.clone());
            }

            // Is there a pending download?
            match self_locked.pending_downloads.get(&hash) {
                Some(pending) => pending.clone(),
                None => {
                    // Download now
                    let download = self.clone().into_download(hash);
                    let shared = download.boxed().shared();
                    self_locked.pending_downloads.insert(hash, shared.clone());
                    shared
                }
            }
        };

        // By this point we have a pending download (either old or new) to await
        return pending.await
    }

    pub fn len(&self) -> usize {
        self.lock().unwrap().cache.len()
    }

    pub fn update_from_index(&self, files: &ArchiveIndexHashToFile) {
        self.lock().unwrap().cache.retain(|hash, file| {
            // Remove any files which either no longer exist, or have the wrong timestamp
            if let Some(file_data) = files.get(hash) && file.timestamp == file_data.timestamp {
                return true;
            }
            false
        });
    }

    async fn into_download(self, hash: FileHash) -> Result<ZipFile, UnboxerError> {
        let dest_path = {
            let mut self_locked = self.lock()?;
            self_locked.download_counter = self_locked.download_counter.wrapping_add(1);
            format!("{}/{}_{:x}", self_locked.cache_folder, hash, self_locked.download_counter)
        };
        let response = self.into_download_inner(hash, dest_path.as_str()).await;

        // Remove the pending download now, no matter what happened
        self.lock()?.pending_downloads.remove(&hash);
        // And if it there was a problem remove the downloaded file
        if response.is_err() {
            let _ = fs::remove_file(dest_path.as_str()).await;
        }

        response
    }

    #[allow(clippy::wrong_self_convention)]
    async fn into_download_inner(&self, hash: FileHash, dest_path: &str) -> Result<ZipFile, UnboxerError> {
        let (archive_index, archive_url, client) = {
            let self_locked = self.lock()?;
            (
                self_locked.archive_index.clone(),
                self_locked.archive_url.clone(),
                self_locked.client.clone(),
            )
        };

        // Get data for this hash
        let file_data = archive_index.read()?.hash_to_file.get(&hash).unwrap().clone();
        // Download the file
        let url = format!("{}if-archive/{}", archive_url, file_data.path);
        download_to_file(&client, &url, dest_path).await?;

        // Create a ZipFileInner, which will handle processing the downloaded file
        let zipfile = Arc::new(ZipFileInner::new(&file_data, dest_path).await?);

        // Add this zipfile into the cache
        // Except: it's very unlikely to happen, but it's possible that a file could be either updated or removed
        // from the index while it is being downloaded. If that's the case, don't add it to the cache.
        if let Some(new_file_data) = archive_index.read()?.hash_to_file.get(&hash) && new_file_data.timestamp == file_data.timestamp {
            let _ = self.lock()?.cache.put_with_weight(hash, zipfile.clone());
        }

        Ok(zipfile)
    }

    /** Add a file from a local (pre-downloaded) file */
    #[cfg(test)]
    async fn add_local(&self, hash: FileHash, dest_path: &str) -> Result<(), UnboxerError> {
        let archive_index = self.lock()?.archive_index.clone();
        let file_data = archive_index.read()?.hash_to_file.get(&hash).unwrap().clone();
        let mut zipfile = ZipFileInner::new(&file_data, dest_path).await?;
        zipfile.local_file = true;
        let _ = self.lock()?.cache.put_with_weight(hash, Arc::new(zipfile));
        Ok(())
    }
}

pub struct ZipFileScale;
impl WeightScale<FileHash, ZipFile> for ZipFileScale {
    fn weight(&self, _key: &FileHash, value: &ZipFile) -> usize {
        value.length as usize
    }
}

pub type ZipFile = Arc<ZipFileInner>;

#[derive(Debug)]
#[enum_dispatch]
pub enum ZipFileInner {
    TarGz(ZipFileTarGz),
    Zip(ZipFileZip),
}
#[derive(Debug)]
pub struct ZipFileTarGz (ZipFileInnerData);
#[derive(Debug)]
pub struct ZipFileZip (ZipFileInnerData);

#[enum_dispatch(ZipFileInner)]
pub trait ZipFileData {
    /** Fill in the contents (list of containing files) for this zip */
    async fn fill_contents(&mut self) -> Result<(), UnboxerError>;
    /** Extract a file from a zip, returning a Vec */
    async fn get_file_all(&self, id: usize) -> Result<Vec<u8>, UnboxerError>;
    /** Extract a file from a zip into a streaming Body */
    async fn get_file_body_stream(&self, id: usize) ->  Result<Body, UnboxerError>;
    /** Extract a file from a zip, up to max_length */
    async fn get_file_vec(&self, id: usize, max_length: usize) -> Result<Vec<u8>, UnboxerError>;
}

#[derive(Debug, Default)]
pub struct ZipFileInnerData {
    archive_type: ArchiveType,
    /** A hash of normalised file names to a file ID */
    pub contents: Arc<AHashMap<String, usize>>,
    pub length: u64,
    local_file: bool,
    /** The path of this file in the file system (ie, the hash without file extension) */
    path: String,
    timestamp: u64,
}

impl ZipFileInner {
    async fn new(file_data: &ArchiveIndexFileData, path: &str) -> Result<Self, UnboxerError> {
        // Create a ZipFileInner
        let extension = Utf8Path::new(&file_data.path).extension().unwrap().to_lowercase();
        let (archive_type, mut zipfile) = match extension.as_str() {
            "gz" | "tgz" => (ArchiveType::GZip, ZipFileInner::TarGz(ZipFileTarGz (ZipFileInnerData::default()))),
            "z" => (ArchiveType::Lzw, ZipFileInner::TarGz(ZipFileTarGz (ZipFileInnerData::default()))),
            "zip" => (ArchiveType::Zip, ZipFileInner::Zip(ZipFileZip (ZipFileInnerData::default()))),
            _ => unreachable!()
        };
        zipfile.archive_type = archive_type;
        zipfile.path = path.to_string();
        zipfile.timestamp = file_data.timestamp;

        // Set the file's length
        let file = File::open(path).await?;
        zipfile.length = file.metadata().await?.len();

        // Fill in the contents
        zipfile.fill_contents().await?;

        Ok(zipfile)
    }

    /** Try to detect the encoding of a file from this zip */
    pub async fn detect_text_encoding(&self, id: usize) -> Result<(Vec<u8>, String), UnboxerError> {
        let data = self.get_file_all(id).await?;
        let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
        detector.feed(&data, true);
        let encoding = detector.guess(None, Utf8Detection::Allow);
        Ok((data, encoding.name().to_string()))
    }
}

impl Drop for ZipFileInnerData {
    fn drop(&mut self) {
        if !self.local_file {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

impl ZipFileTarGz {
    /** We handle two compression formats; they're mostly the same except for the decoder, so use a helper function */
    async fn find_file(&self, id: usize) -> Result<Entry<Archive<Pin<Box<dyn AsyncRead + Send>>>>, UnboxerError> {
        // We'll decompress .gz files with async-compression
        let decoder: Pin<Box<dyn AsyncRead + Send>> = if let ArchiveType::GZip = self.archive_type {
            let file = File::open(&self.path).await?;
            let buf = BufReader::new(file);
            Box::pin(GzipDecoder::new(buf))
        }
        // And .Z files with gzip in a subprocess
        else {
            let mut child = Command::new("gzip")
                .args(["-cd", &self.path])
                .stdout(std::process::Stdio::piped())
                .spawn()?;
            let reader = BufReader::new(child.stdout.take().unwrap());
            Box::pin(reader)
        };
        let tar = Archive::new(decoder);
        let mut entries = tar.entries()?;
        while let Some(file) = entries.next().await {
            let file = file?;
            if file.raw_file_position() as usize == id {
                return Ok(file);
            }
        }
        panic!("Could not find file")
    }
}

impl ZipFileData for ZipFileTarGz {
    async fn fill_contents(&mut self) -> Result<(), UnboxerError> {
        let mut contents = AHashMap::new();
        let decoder: Pin<Box<dyn AsyncRead + Send>> = if let ArchiveType::GZip = self.archive_type {
            let file = File::open(&self.path).await?;
            let buf = BufReader::new(file);
            Box::pin(GzipDecoder::new(buf))
        }
        else {
            let mut child = Command::new("gzip")
                .args(["-cd", &self.path])
                .stdout(std::process::Stdio::piped())
                .spawn()?;
            let reader = BufReader::new(child.stdout.take().unwrap());
            Box::pin(reader)
        };
        let tar = Archive::new(decoder);
        let mut entries = tar.entries()?;
        while let Some(file) = entries.next().await {
            let file = file?;
            // Clean the path, to remove initial ./ etc
            let path = path_clean::clean(file.path().unwrap()).into_string().expect("file path had bad unicode");
            contents.insert(path, file.raw_file_position() as usize);
        }
        self.contents = Arc::new(contents);
        Ok(())
    }

    async fn get_file_all(&self, id: usize) -> Result<Vec<u8>, UnboxerError> {
        let mut file = self.find_file(id).await?;
        let size = file.header().size()? as usize;
        let mut contents = Vec::with_capacity(size);
        file.read_to_end(&mut contents).await?;
        Ok(contents)
    }

    async fn get_file_body_stream(&self, id: usize) ->  Result<Body, UnboxerError> {
        let file = self.find_file(id).await?;
        let stream = ReaderStream::new(file);
        Ok(Body::from_stream(stream))
    }

    async fn get_file_vec(&self, id: usize, max_length: usize) -> Result<Vec<u8>, UnboxerError> {
        let mut file = self.find_file(id).await?;
        let vec: Vec<u8> = std::iter::repeat_n(0, max_length).collect();
        let mut buf = vec.into_boxed_slice();
        let read = file.read(&mut buf).await?;
        let mut vec = Vec::from(buf);
        vec.truncate(read);
        Ok(vec)
    }
}

impl ZipFileData for ZipFileZip {
    async fn fill_contents(&mut self) -> Result<(), UnboxerError> {
        let file = StdFile::open(&self.path).unwrap();
        let contents = task::spawn_blocking(move || -> Result<AHashMap<String, usize>, UnboxerError> {
            let mut contents = AHashMap::new();
            let mut raw_contents: Vec<u8> = Vec::new();
            let archive = zip::ZipArchive::new(&file).unwrap();
            let mut archive_iter = ZipIterable::try_new(&file, Config::default())?;
            let file_index = |raw_name: &[u8]| archive.index_for_name_raw(raw_name).unwrap();
            for entry in archive_iter.files()? {
                let entry = entry?;
                if entry.is_file() {
                    // Add UTF8 names directly to the contents list
                    if entry.flags().matching(ZipFlags::LanguageEncoding) && let Some(path) = entry.enclosed_name() {
                        contents.insert(path.into_string().expect("zip file had invalid unicode"), file_index(entry.name_raw()));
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
                for entry in archive_iter.files()? {
                    let entry = entry?;
                    if entry.is_file() {
                        // This time we want non-UTF8 files
                        if !entry.flags().matching(ZipFlags::LanguageEncoding) {
                            match encoding {
                                // Decode using encoding_rs
                                Some(encoding) => {
                                    contents.insert(encoding.decode(entry.name_raw()).0.to_string(), file_index(entry.name_raw()));
                                },
                                // Or just send the original if it was ASCII only
                                None => {
                                    if let Some(path) = entry.enclosed_name() {
                                        contents.insert(path.into_string().expect("zip file had invalid unicode"), file_index(entry.name_raw()));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Ok(contents)
        }).await??;
        self.contents = Arc::new(contents);
        Ok(())
    }

    async fn get_file_all(&self, id: usize) -> Result<Vec<u8>, UnboxerError> {
        let file = StdFile::open(&self.path).unwrap();
        task::spawn_blocking(move || {
            let mut archive = zip::ZipArchive::new(file).unwrap();
            let mut file = archive.by_index(id)?;
            let mut vec = Vec::new();
            file.read_to_end(&mut vec)?;
            Ok(vec)
        }).await?
    }

    async fn get_file_body_stream(&self, id: usize) -> Result<Body, UnboxerError> {
        let file = StdFile::open(&self.path).unwrap();
        let (tx, rx) = mpsc::channel::<Result<Vec<u8>, UnboxerError>>(32);
        task::spawn_blocking(move || {
            let mut archive = zip::ZipArchive::new(file).unwrap();
            let mut file = match archive.by_index(id) {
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
        Ok(Body::from_stream(stream))
    }

    async fn get_file_vec(&self, id: usize, max_length: usize) -> Result<Vec<u8>, UnboxerError> {
        let file = StdFile::open(&self.path).unwrap();
        task::spawn_blocking(move || {
            let mut archive = zip::ZipArchive::new(file).unwrap();
            let mut file = archive.by_index(id)?;
            let vec: Vec<u8> = std::iter::repeat_n(0, max_length).collect();
            let mut buf = vec.into_boxed_slice();
            let read = file.read(&mut buf)?;
            let mut vec = Vec::from(buf);
            vec.truncate(read);
            vec.shrink_to_fit();
            Ok(vec)
        }).await?
    }
}

impl Deref for ZipCache {
    type Target = Arc<Mutex<ZipCacheInner>>;
    fn deref(&self) -> &Self::Target {
        &self.0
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

#[cfg(test)]
pub mod test {
    use rstest::*;
    use crate::archive_index::test::test_archive_index_static;
    use super::*;

    /** A test ZipCache with some files loaded locally */
    #[fixture]
    pub async fn test_zip_cache(test_archive_index_static: ArchiveIndex) -> ZipCache {
        let cache = ZipCache(Arc::new(Mutex::new(ZipCacheInner {
            archive_index: test_archive_index_static.clone(),
            archive_url: UnboxerOptions::default().archive_url,
            cache: CLruCache::with_config(
                CLruCacheConfig::new(NonZeroUsize::new(UnboxerOptionsCache::default().max_size).unwrap())
                .with_hasher(RandomState::new())
                .with_scale(ZipFileScale),
            ),
            cache_folder: CACHE_FOLDER.into(),
            client: reqwest::Client::new(),
            download_counter: 0,
            pending_downloads: AHashMap::new(),
        })));

        let files = [
            "download-tools/unix/sciibin-3.1.tar.Z",
            "games/agt/WizCastle2.zip",
            "games/glulx/Nightfall.zip",
            "games/ink/A Woman's Duty.zip",
            "games/pc/adv350de.zip",
            "games/pc/mansion-19.2.tar.gz",
            "games/pc/spanish/zoo.zip",
            "games/source/inform/eliza.zip",
            "games/twine/EscapeFromClusterZeta.zip",
            "games/twine/spanish/biblioteca.zip",
            "games/zcode/russian/metamorpR.zip",
            "infocom/interpreters/filfre/filfre.zip",
            "infocom/interpreters/fizmo/fizmo-0.6.1.tar.gz",
            "programming/editors/inform.xml.tgz",
        ];
        for file in files {
            cache.add_local(FileHash::from_path(file), &format!("../test/test-files/{}", file)).await.unwrap();
        }

        cache
    }
}

#[cfg(test)]
mod pending_download;
