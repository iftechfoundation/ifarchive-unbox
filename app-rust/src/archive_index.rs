/*

Process the IF Archive's index
==============================

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

use std::borrow::Cow;
use std::error::Error;
use std::fmt::{self, Display, Formatter};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ahash::{AHashMap, AHashSet};
use futures::StreamExt;
use reqwest::Client;
use reqwest::header::ETAG;
use serde::Deserialize;
use sha2::{Digest, Sha512};
use tokio::fs::{self, File};
use tokio::io::{AsyncWriteExt, BufWriter};

use super::*;

const INDEX_ETAG_PATH: &str = "data/archive-etag.txt";
const INDEX_XML_PATH: &str = "data/Master-Index.xml";

/** A hash representing a single file from the IF Archive */
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct FileHash(u64);

impl From<&str> for FileHash {
    fn from(path: &str) -> Self {
        let hash = Sha512::digest(path);
        let mut bytes = [0; 8];
        bytes[2..].copy_from_slice(&hash.as_slice()[0..6]);
        FileHash(u64::from_be_bytes(bytes))
    }
}

impl Display for FileHash {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        write!(f, "{:0>10}", radix_fmt::radix_36(self.0))
    }
}

pub type ArchiveIndexShared = Arc<RwLock<ArchiveIndex>>;

#[derive(Default)]
pub struct ArchiveIndex {
    client: Client,
    etag: String,
    index_url: String,

    pub blocked_files: AHashSet<FileHash>,
    pub hash_to_file: AHashMap<FileHash, ArchiveIndexFileData>,
    pub path_to_hash: AHashMap<String, FileHash>,
    pub symlinked_dirs: Vec<(String, String)>,
    pub symlinked_files: AHashMap<String, String>,
}

#[derive(Clone)]
pub struct ArchiveIndexFileData {
    pub path: String,
    pub timestamp: SystemTime,
}

impl ArchiveIndex {
    pub async fn new(options: &UnboxerOptions, client: &Client) -> Result<ArchiveIndexShared, Box<dyn Error>> {
        let mut etag: String = String::new();

        // Check if we have a saved copy of the index, and if it's out of date
        if fs::try_exists(INDEX_XML_PATH).await? && fs::try_exists(INDEX_ETAG_PATH).await? {
            etag = fs::read_to_string(INDEX_ETAG_PATH).await?;
        }

        let mut index = ArchiveIndex {
            client: client.clone(),
            etag,
            index_url: options.index.index_url.clone(),
            ..Default::default()
        };

        index.check_for_updates(true).await?;

        Ok(Arc::new(RwLock::new(index)))
    }

    /** Check if the IF Archive's Master-Index.xml has been updated */
    async fn check_for_updates(&mut self, force_parse: bool) -> Result<(), Box<dyn Error>> {
        // Make a HEAD request to Master-Index.xml
        let response = self.client.head(&self.index_url).send().await?;
        let new_etag = response.headers().get(ETAG).expect("ArchiveIndex: Master-Index.xml had no ETAG header")
            .to_str().expect("ArchiveIndex: Master-Index.xml ETAG header is not safe ASCII");

        // Download Master-Index.xml if it has changed
        let etag_changed = new_etag != self.etag;
        if etag_changed {
            println!("ArchiveIndex: Master-Index.xml has changed! Updating the index");
            let file = File::create(INDEX_XML_PATH).await?;
            let mut writer = BufWriter::new(file);
            let response = self.client.get(&self.index_url).send().await?;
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
            self.parse_xml().await?;
        }

        Ok(())
    }

    /** Parse Master-Index.xml to extract the information we need from it */
    async fn parse_xml(&mut self) -> Result<(), Box<dyn Error>> {
        #[derive(Deserialize)]
        struct MasterIndex {
            file: Vec<FileData>,
        }

        #[derive(Deserialize)]
        struct FileData {
            metadata: Option<Metadata>,
            path: Cow<'static, str>,
            rawdate: Option<u64>,
            symlink: Option<Symlink>,
        }

        #[derive(Deserialize)]
        struct Metadata {
            item: Vec<MetadataItem>,
        }

        #[derive(Deserialize)]
        struct MetadataItem {
            key: Cow<'static, str>,
            value: Vec<Cow<'static, str>>,
        }

        enum Symlink {
            Dir {name: Cow<'static, str>},
            File {path: Cow<'static, str>},
        }
        quick_xml::impl_deserialize_for_internally_tagged_enum!{
            Symlink, "@type",
            ("dir" => Dir {
                name: Cow<'static, str>,
            }),
            ("file" => File {
                path: Cow<'static, str>,
            }),
        }

        // Just read the XML into memory. It's only ~15MB
        let xml_data = fs::read_to_string(INDEX_XML_PATH).await?;
        let parsed_data: MasterIndex = quick_xml::de::from_str(&xml_data)?;

        self.blocked_files.clear();
        self.hash_to_file.clear();
        self.path_to_hash.clear();
        self.symlinked_dirs.clear();
        self.symlinked_files.clear();

        // Process each <file> record
        for file in parsed_data.file {
            // Trim if-archive/ from the path
            let file_path = &file.path[11..];
            // Handle symlinks
            if let Some(symlink) = file.symlink {
                match symlink {
                    Symlink::Dir {name} => {
                        self.symlinked_dirs.push((file_path.to_string(), name[11..].to_string()));
                    },
                    Symlink::File {path} => {
                        if supported_zip_format(file_path) {
                            // Resolve the relative path
                            self.symlinked_files.insert(file_path.to_string(), path_clean::clean(format!("{}{}", file_path, path)).into_string().expect("path somehow had bad unicode"));
                        }
                    },
                }
            }
            // Regular files
            else if supported_zip_format(file_path) {
                // We use 48 bits of the sha512 hash of the path
                let hash = FileHash::from(file_path);
                self.hash_to_file.insert(hash, ArchiveIndexFileData {
                    path: file_path.to_string(),
                    timestamp: UNIX_EPOCH + Duration::from_secs(file.rawdate.expect("file has no rawdate")),
                });
                self.path_to_hash.insert(file_path.to_string(), hash);

                if let Some(metadata) = file.metadata {
                    for item in metadata.item {
                        if item.key == "unbox-block" && let Some(value) = item.value.get(0) {
                            if value == "true" {
                                self.blocked_files.insert(hash);
                            }
                        }
                    }
                }
            }
        }

        println!("ArchiveIndex: found {} zip files, {} symlinked dirs, {} symlinked files, {} blocked files", self.hash_to_file.len(), self.symlinked_dirs.len(), self.symlinked_files.len(), self.blocked_files.len());

        Ok(())
    }
}