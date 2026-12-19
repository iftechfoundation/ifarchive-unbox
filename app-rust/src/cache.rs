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
use camino::{Utf8Path, Utf8PathBuf};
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

#[derive(Debug, Default)]
enum ArchiveType {
    #[default]
    GZip,
    Lzw,
    Zip,
}

pub type ZipCacheShared = Arc<ZipCache>;

pub struct ZipCache {
    folder: Utf8PathBuf,
    archive_index: ArchiveIndexShared,
    archive_url: String,
    client: Client,

    cache: Mutex<CLruCache<FileHash, ZipFile, RandomState, ZipFileScale>>,
    pending_downloads: Mutex<AHashMap<FileHash, SharedFutureZipFile>>,
}
type SharedFutureZipFile = Shared<BoxFuture<'static, Result<ZipFile, UnboxerError>>>;

impl ZipCache {
    pub async fn new(
        archive_index: &ArchiveIndexShared, client: &Client, options: &UnboxerOptions,
        data_dir: &Utf8Path,
    ) -> Result<ZipCacheShared, Box<dyn Error>> {
        // Empty an old cache directory by deleting and recreating it
        let folder = data_dir.join("cache");
        let _ = fs::remove_dir_all(&folder).await;
        fs::create_dir(&folder).await?;

        let cache = Self {
            folder,
            archive_index: archive_index.clone(),
            archive_url: options.archive_url.clone(),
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
        let file_data = self.archive_index.read().await.hash_to_file.get(&hash).unwrap().clone();
        // Download the file
        let url = format!("{}if-archive/{}", self.archive_url, file_data.path);
        let path = self.folder.join(hash.to_string());
        download_to_file(&self.client, &url, path.as_str()).await?;

        // Create a ZipFileInner, which will handle processing the downloaded file
        let zipfile = ZipFileInner::new(file_data, path.as_str()).await?;

        // Add this zipfile into the cache
        let zipfile = Arc::new(zipfile);
        let _ = self.cache.lock()?.put_with_weight(hash, zipfile.clone());
        self.pending_downloads.lock()?.remove(&hash);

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
    /** The path of this file in the file system (ie, the hash without file extension) */
    path: String,
}

impl ZipFileInner {
    async fn new(file_data: ArchiveIndexFileData, path: &str) -> Result<Self, UnboxerError> {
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
        let _ = std::fs::remove_file(&self.path);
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
mod tests;
