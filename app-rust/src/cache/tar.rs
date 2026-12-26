/*

.tar support
============

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

use std::ops::{Deref, DerefMut};
use std::pin::Pin;
use std::sync::Arc;

use ahash::AHashMap;
use async_compression::tokio::bufread::GzipDecoder;
use async_tar::{Archive, Entry};
use axum::body::Body;
use futures::StreamExt;
use tokio::fs::File;
use tokio::io::{AsyncRead, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio_util::io::ReaderStream;

use crate::*;

#[derive(Debug)]
pub struct ZipFileTarGz (pub ZipFileInnerData);

impl ZipFileTarGz {
    /** We handle two compression formats; they're mostly the same except for the decoder, so use a helper function */
    async fn load_tar(&self) -> Result<Archive<Pin<Box<dyn AsyncRead + Send>>>, UnboxerError> {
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
        Ok(Archive::new(decoder))
    }

    /** Find a file */
    async fn find_file(&self, id: u32) -> Result<Entry<Archive<Pin<Box<dyn AsyncRead + Send>>>>, UnboxerError> {
        let tar = self.load_tar().await?;
        let mut entries = tar.entries()?;
        while let Some(file) = entries.next().await {
            let file = file?;
            if file.raw_file_position() as u32 == id {
                return Ok(file);
            }
        }
        panic!("Could not find file")
    }
}

impl ZipFileData for ZipFileTarGz {
    async fn fill_contents(&mut self) -> Result<(), UnboxerError> {
        let mut contents = AHashMap::new();
        let tar = self.load_tar().await?;
        let mut entries = tar.entries()?;
        while let Some(file) = entries.next().await {
            let file = file?;
            // Clean the path, to remove initial ./ etc
            let path = path_clean::clean(file.path().unwrap()).into_string().expect("file path had bad unicode");
            contents.insert(path, ZipFileID::new(file.raw_file_position() as u32));
        }
        self.contents = Arc::new(contents);
        Ok(())
    }

    async fn get_file_all(&self, id: ZipFileID) -> Result<Vec<u8>, UnboxerError> {
        let mut file = self.find_file(id.id).await?;
        let size = file.header().size()? as usize;
        let mut contents = Vec::with_capacity(size);
        file.read_to_end(&mut contents).await?;
        Ok(contents)
    }

    async fn get_file_body_stream(&self, id: ZipFileID) ->  Result<Body, UnboxerError> {
        let file = self.find_file(id.id).await?;
        let stream = ReaderStream::new(file);
        Ok(Body::from_stream(stream))
    }

    async fn get_file_vec(&self, id: ZipFileID, max_length: usize) -> Result<Vec<u8>, UnboxerError> {
        let mut file = self.find_file(id.id).await?;
        let vec: Vec<u8> = std::iter::repeat_n(0, max_length).collect();
        let mut buf = vec.into_boxed_slice();
        let read = file.read(&mut buf).await?;
        let mut vec = Vec::from(buf);
        vec.truncate(read);
        Ok(vec)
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