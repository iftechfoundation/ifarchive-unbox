/*

.zip support
============

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

use std::fs::File;
use std::io::Read;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use ahash::AHashMap;
use axum::body::Body;
use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use futures::StreamExt;
use tokio::fs::File as tokio_File;
use tokio::io::{AsyncWriteExt, BufWriter};
use tokio::sync::mpsc;
use tokio::task;
use tokio_stream::wrappers::ReceiverStream;
use zip::read::Config;
use zip::unstable::format::flags::ZipFlags;
use zip::unstable::read::ZipIterable;

use crate::*;

const BUFFER_SIZE: usize = 32768;

#[derive(Debug)]
pub struct ZipFileZip (pub ZipFileInnerData);

impl ZipFileData for ZipFileZip {
    async fn fill_contents(&mut self) -> Result<(), UnboxerError> {
        let file = File::open(&self.path).unwrap();
        let contents = get_contents(file.try_clone()?).await?;
        let mut results = AHashMap::new();
        for (path, id) in contents {
            let zipfileid = ZipFileID::new(id);
            results.insert(path.clone(), zipfileid);
            // Process nested zips
            if path.ends_with(".zip") {
                // Write the nested file to a tempfile
                let tempfile = tempfile::tempfile()?;
                let tempfile_tokio = tokio_File::from_std(tempfile.try_clone()?);
                let mut stream = get_stream(file.try_clone()?, id);
                write_stream_to_file!(tempfile_tokio, stream);

                // Now get the nested zip's contents too
                let contents = get_contents(tempfile).await?;
                for (nested_path, nested_id) in contents {
                    let zipfileid = ZipFileID {
                        id, 
                        nested: Some(nested_id),
                    };
                    results.insert(format!("{}/{}", path, nested_path), zipfileid);
                }
            }
        }
        self.contents = Arc::new(results);
        Ok(())
    }

    async fn get_file_all(&self, id: ZipFileID) -> Result<Vec<u8>, UnboxerError> {
        let (file, id) = get_file(&self.path, id).await.unwrap();
        task::spawn_blocking(move || {
            let mut archive = zip::ZipArchive::new(file).unwrap();
            let mut file = archive.by_index(id as usize)?;
            let mut vec = Vec::new();
            file.read_to_end(&mut vec)?;
            Ok(vec)
        }).await?
    }

    async fn get_file_body_stream(&self, id: ZipFileID) -> Result<Body, UnboxerError> {
        let (file, id) = get_file(&self.path, id).await.unwrap();
        let stream = get_stream(file, id);
        Ok(Body::from_stream(stream))
    }

    async fn get_file_vec(&self, id: ZipFileID, max_length: usize) -> Result<Vec<u8>, UnboxerError> {
        let (file, id) = get_file(&self.path, id).await.unwrap();
        task::spawn_blocking(move || {
            let mut archive = zip::ZipArchive::new(file).unwrap();
            let mut file = archive.by_index(id as usize)?;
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

/** Get the contents of a zip file */
async fn get_contents(file: File) -> Result<Vec<(String, u32)>, UnboxerError> {
    let contents = task::spawn_blocking(move || -> Result<Vec<(String, usize)>, UnboxerError> {
        let mut contents = Vec::new();
        let mut raw_contents: Vec<u8> = Vec::new();
        let archive = zip::ZipArchive::new(&file).unwrap();
        let mut archive_iter = ZipIterable::try_new(&file, Config::default())?;
        let file_index = |raw_name: &[u8]| archive.index_for_name_raw(raw_name).unwrap();
        for entry in archive_iter.files()? {
            let entry = entry?;
            if entry.is_file() {
                // Add UTF8 names directly to the contents list
                if entry.flags().matching(ZipFlags::LanguageEncoding) && let Some(path) = entry.enclosed_name() {
                    contents.push((path.into_string().expect("zip file had invalid unicode"), file_index(entry.name_raw())));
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
                                contents.push((encoding.decode(entry.name_raw()).0.to_string(), file_index(entry.name_raw())));
                            },
                            // Or just send the original if it was ASCII only
                            None => {
                                if let Some(path) = entry.enclosed_name() {
                                    contents.push((path.into_string().expect("zip file had invalid unicode"), file_index(entry.name_raw())));
                                }
                            }
                        }
                    }
                }
            }
        }
        Ok(contents)
    }).await??;
    Ok(contents.into_iter().map(|(path, id)| (path, id as u32)).collect())
}

/** Get a std File for a ZipFileID, which could be a nested .zip */
async fn get_file(path: &str, id: ZipFileID) -> Result<(File, u32), UnboxerError> {
    let file = File::open(path).unwrap();
    match id.nested {
        None => Ok((file, id.id)),
        Some(nested_id) => {
            // Write the nested file to a tempfile
            let tempfile = tempfile::tempfile()?;
            let tempfile_tokio = tokio_File::from_std(tempfile.try_clone()?);
            let mut stream = get_stream(file, id.id);
            write_stream_to_file!(tempfile_tokio, stream);
            Ok((tempfile, nested_id))
        },
    }
}

fn get_stream(file: File, id: u32) -> ReceiverStream<Result<Vec<u8>, UnboxerError>> {
    let (tx, rx) = mpsc::channel::<Result<Vec<u8>, UnboxerError>>(32);
    task::spawn_blocking(move || {
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let mut file = match archive.by_index(id as usize) {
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
    ReceiverStream::new(rx)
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