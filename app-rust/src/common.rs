/*

IF Archive common constants and functions
=========================================

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

use core::str::FromStr;
use std::fmt::{self, Display, Formatter};
use std::sync::{Arc, LazyLock, PoisonError};

use ahash::AHashMap;
use axum::response::{IntoResponse, Response};
use futures::StreamExt;
use http::StatusCode;
use quick_xml::errors::serialize::DeError;
use regex::Regex;
use reqwest::Client;
use serde_with::{DeserializeFromStr, SerializeDisplay};
use sha2::{Digest, Sha512};
use tokio::fs::File;
use tokio::io::{AsyncWriteExt, BufWriter};

/** An error of the IF Archive Unboxing server */
#[derive(Clone, Debug, thiserror::Error)]
pub enum UnboxerError {
    // First our custom app errors
    #[error("Error downloading from the IF Archive")]
    Download,
    #[error("Master-Index.xml had no ETag header")]
    MasterIndexNoETag,
    #[error("Master-Index.xml had unexpected status: {code}")]
    MasterIndexUnexpectedStatus {code: StatusCode},

    // And then wrap some other errors
    #[error("HTTP header error")]
    HttpHeader(#[from] Arc<http::header::ToStrError>),
    #[error("io error")]
    Io(#[from] Arc<std::io::Error>),
    #[error("tokio join error")]
    Join(#[from] Arc<tokio::task::JoinError>),
    #[error("a mutex was poisoned")]
    Poison,
    #[error("quick-xml deserialize error")]
    QuickXmlDeError(#[from] Arc<DeError>),
    #[error("render error")]
    Render(#[from] Arc<handlebars::RenderError>),
    #[error("reqwest error")]
    Reqwest(#[from] Arc<reqwest::Error>),
    #[error("zip error")]
    Zip(#[from] zip::result::ZipError),
}

macro_rules! from_err {
    ($($source:ty => $variant:ident),+ $(,)?) => {
        $(
            impl From<$source> for UnboxerError {
                fn from(err: $source) -> Self {
                    UnboxerError::$variant(Arc::new(err))
                }
            }
        )+
    };
}

from_err!(
    http::header::ToStrError => HttpHeader,
    std::io::Error => Io,
    tokio::task::JoinError => Join,
    handlebars::RenderError => Render,
    reqwest::Error => Reqwest,
    DeError => QuickXmlDeError,
);

impl<T> From<PoisonError<T>> for UnboxerError {
    fn from(_: PoisonError<T>) -> Self {
        UnboxerError::Poison
    }
}

impl IntoResponse for UnboxerError {
    fn into_response(self) -> Response {
        (match self {
            UnboxerError::Download => StatusCode::BAD_GATEWAY,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        }, self.to_string()).into_response()
    }
}

/** A hash representing a single file from the IF Archive */
#[derive(Clone, Copy, Debug, Default, DeserializeFromStr, Eq, Hash, PartialEq, SerializeDisplay)]
pub struct FileHash(u64);

impl FileHash {
    pub fn from_path(path: &str) -> Self {
        let hash = Sha512::digest(path);
        let mut bytes = [0; 8];
        bytes[2..].copy_from_slice(&hash.as_slice()[0..6]);
        FileHash(u64::from_be_bytes(bytes))
    }
}

impl FromStr for FileHash {
    type Err = std::num::ParseIntError;
    fn from_str(val: &str) -> Result<Self, Self::Err> {
        u64::from_str_radix(val, 36).map(FileHash)
    }
}

impl Display for FileHash {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        write!(f, "{:0>10}", radix_fmt::radix_36(self.0).to_string())
    }
}

/** Certain rare files require their safe files to be served from the subdomain
    https://github.com/iftechfoundation/ifarchive-unbox/issues/61
    When adding subdomains to this list, we need to manually add them in the Cloudflare admin tool */
pub static ALLOWED_SUBDOMAINS: LazyLock<Vec<FileHash>> = LazyLock::new(|| vec![
    // /if-archive/games/competition2024/Games/Quest_for_the_Teacup_of_Minor_Sentimental_Value.zip
    FileHash::from_str("2k788xeots").unwrap(),
]);

/** Map of common IF file suffixes to MIME types */
pub static COMMON_FILE_TYPES: LazyLock<AHashMap<&str, &str>> = LazyLock::new(|| AHashMap::from([
    ("a3c", "application/x-alan"),
    ("acd", "application/x-alan"),
    ("agx", "application/x-agt"),
    ("blb", "application/x-blorb"),
    ("blorb", "application/x-blorb"),
    ("d$$", "application/x-agt"),
    ("gam", "application/x-tads"),
    ("gblorb", "application/x-blorb;profile=\"glulx\""),
    ("glb", "application/x-blorb;profile=\"glulx\""),
    ("hex", "application/x-hugo"),
    ("t3", "application/x-t3vm-image"),
    ("taf", "application/x-adrift"),
    ("ulx", "application/x-glulx"),
    ("zblorb", "application/x-blorb;profile=\"zcode\""),
    ("zlb", "application/x-blorb;profile=\"zcode\""),
    ("z3", "application/x-zmachine"),
    ("z4", "application/x-zmachine"),
    ("z5", "application/x-zmachine"),
    ("z6", "application/x-zmachine"),
    ("z7", "application/x-zmachine"),
    ("z8", "application/x-zmachine"),
]));

/** Is a file path for a supported zip format? */
pub static SUPPORTED_ZIP_FORMATS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.(tar\.gz|tgz|tar\.z|zip)$").unwrap());

/** Regex: what file types must be handled by a subdomain?
    (HTML and SVG can have scripting, so they must be isolated. Media files can be on the main domain so that the CDN can cache them.) */
pub static UNSAFE_FILES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.(html?|svg)$").unwrap());

/** Valid IF Archive URL domains */
pub static VALID_ORIGINS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(https?://(mirror\.|www\.)?ifarchive\.org)?/").unwrap());

/** Download a URL to a file */
pub async fn download_to_file(client: &Client, url: &str, dest: &str) -> Result<(), UnboxerError> {
    let response = client.get(url).send().await?;
    if response.status() != StatusCode::OK {
        return Err(UnboxerError::Download);
    }
    let file = File::create(dest).await?;
    let mut stream = response.bytes_stream();
    write_stream_to_file!(file, stream);
    Ok(())
}

/** Write a stream to a tokio File */
#[macro_export]
macro_rules! write_stream_to_file {
    ($file:ident, $stream:ident) => {
        let mut writer = BufWriter::new($file);
        while let Some(chunk) = $stream.next().await {
            tokio::io::copy(&mut chunk?.as_ref(), &mut writer).await?;
        }
        writer.flush().await?;
    };
}
pub(crate) use write_stream_to_file;