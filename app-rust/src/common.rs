/*

IF Archive common constants and functions
=========================================

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

use std::sync::{Arc, LazyLock, PoisonError};

use futures::StreamExt;
use regex::Regex;
use reqwest::Client;
use tokio::fs::File;
use tokio::io::{AsyncWriteExt, BufWriter};

/** An error of the IF Archive Unboxing server */
#[derive(Clone, Debug, thiserror::Error)]
pub enum UnboxerError {
    #[error("io error")]
    Io(#[from] Arc<std::io::Error>),
    #[error("a mutex was poisoned")]
    PoisonError,
    #[error("reqwest error")]
    Reqwest(#[from] Arc<reqwest::Error>),
    #[error("zip error")]
    Zip(#[from] zip::result::ZipError),
}

impl From<std::io::Error> for UnboxerError {
    fn from(err: std::io::Error) -> Self {
        UnboxerError::Io(Arc::new(err))
    }
}

impl<T> From<PoisonError<T>> for UnboxerError {
    fn from(_: PoisonError<T>) -> Self {
        UnboxerError::PoisonError
    }
}

impl From<reqwest::Error> for UnboxerError {
    fn from(err: reqwest::Error) -> Self {
        UnboxerError::Reqwest(Arc::new(err))
    }
}

/** Download a URL to a file */
pub async fn download_to_file(client: &Client, url: &str, dest: &str) -> Result<(), UnboxerError> {
    let file = File::create(dest).await?;
    let mut writer = BufWriter::new(file);
    let response = client.get(url).send().await?;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        tokio::io::copy(&mut chunk?.as_ref(), &mut writer).await?;
    }
    writer.flush().await?;
    Ok(())
}

/** Is a file path for a supported zip format? */
pub fn supported_zip_format(path: &str) -> bool {
    let path = path.to_lowercase();
    if path.ends_with(".tar.gz")
    || path.ends_with(".tar.z")
    || path.ends_with(".tgz")
    || path.ends_with(".zip") {
        return true
    }
    false
}

/** Valid IF Archive URL domains */
pub static VALID_ORIGINS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(https?://(mirror\.|www\.)?ifarchive\.org)?/").unwrap());