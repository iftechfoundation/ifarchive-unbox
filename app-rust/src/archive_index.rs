/*

Process the IF Archive's index
==============================

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

use std::borrow::Cow;
use std::error::Error;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ahash::{AHashMap, AHashSet};
use reqwest::Client;
use reqwest::header::ETAG;
use serde::Deserialize;
use smart_default::SmartDefault;
use tokio::{fs, task, time};
use tokio::sync::RwLock;

use super::*;

const INDEX_ETAG_PATH: &str = "data/archive-etag.txt";
const INDEX_XML_PATH: &str = "data/Master-Index.xml";

pub type ArchiveIndexShared = Arc<RwLock<ArchiveIndex>>;
pub type ArchiveIndexHashToFile = AHashMap<FileHash, ArchiveIndexFileData>;
pub type ArchiveIndexUpdateCallback = Box<dyn Fn(&ArchiveIndexHashToFile) + Send + Sync>;

#[derive(SmartDefault)]
pub struct ArchiveIndex {
    client: Client,
    etag: String,
    index_url: String,
    #[default(_code = "Box::new(|_files: &ArchiveIndexHashToFile| ())")]
    update_callback: ArchiveIndexUpdateCallback,

    pub blocked_files: AHashSet<FileHash>,
    pub hash_to_file: ArchiveIndexHashToFile,
    pub path_to_hash: AHashMap<String, ArchiveIndexFileData>,
    pub symlinked_dirs: Vec<(String, String)>,
}

#[derive(Clone)]
pub struct ArchiveIndexFileData {
    pub hash: FileHash,
    pub path: String,
    pub timestamp: u64,
}

impl ArchiveIndex {
    pub async fn new(client: &Client, options: &UnboxerOptions) -> Result<ArchiveIndexShared, Box<dyn Error>> {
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

        // Set up a timer to check the index periodically
        let shared = Arc::new(RwLock::new(index));
        {
            let shared = shared.clone();
            let recheck_period = options.index.recheck_period;
            let mut interval = time::interval(Duration::from_mins(recheck_period));
            interval.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
            task::spawn(async move {
                loop {
                    interval.tick().await;
                    let _ = shared.write().await.check_for_updates(false).await;
                }
            });
        }

        Ok(shared)
    }

    /** Check if the IF Archive's Master-Index.xml has been updated */
    pub async fn check_for_updates(&mut self, force_parse: bool) -> Result<bool, Box<dyn Error>> {
        // Make a HEAD request to Master-Index.xml
        let response = self.client.head(&self.index_url).send().await?;
        let new_etag = response.headers().get(ETAG).expect("ArchiveIndex: Master-Index.xml had no ETAG header")
            .to_str().expect("ArchiveIndex: Master-Index.xml ETAG header is not safe ASCII");

        // Download Master-Index.xml if it has changed
        let etag_changed = new_etag != self.etag;
        if etag_changed {
            self.etag = new_etag.to_string();
            println!("ArchiveIndex: Master-Index.xml has changed! Updating the index");
            download_to_file(&self.client, &self.index_url, INDEX_XML_PATH).await?;

            // Write the etag file too
            fs::write(INDEX_ETAG_PATH, new_etag).await?;
        }

        // Update the index
        if etag_changed || force_parse {
            self.parse_xml().await?;

            // And tell the ZipCache to update itself
            (self.update_callback)(&self.hash_to_file);

            return Ok(true);
        }

        Ok(false)
    }

    pub fn set_callback(&mut self, callback: ArchiveIndexUpdateCallback) {
        self.update_callback = callback;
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
        let mut symlinked_files: AHashMap<String, String> = AHashMap::new();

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
                        if SUPPORTED_ZIP_FORMATS.is_match(file_path) {
                            // Resolve the relative path
                            let mut new_path = PathBuf::new();
                            new_path.push(file_path);
                            new_path.pop();
                            new_path.push(path.as_ref());
                            symlinked_files.insert(file_path.to_string(), path_clean::clean(new_path).into_string().expect("path somehow had bad unicode"));
                        }
                    },
                }
            }
            // Regular files
            else if SUPPORTED_ZIP_FORMATS.is_match(file_path) {
                // We use 48 bits of the sha512 hash of the path
                let hash = FileHash::from_path(file_path);
                let file_data = ArchiveIndexFileData {
                    hash,
                    path: file_path.to_string(),
                    timestamp: file.rawdate.expect("file has no rawdate"),
                };
                self.hash_to_file.insert(hash, file_data.clone());
                self.path_to_hash.insert(file_path.to_string(), file_data);

                if let Some(metadata) = file.metadata {
                    for item in metadata.item {
                        if item.key == "unbox-block"
                            && let Some(value) = item.value.first()
                            && value == "true"
                        {
                                self.blocked_files.insert(hash);
                        }
                    }
                }
            }
        }

        // Insert references for the symlinked files into path_to_hash
        for (source, dest) in &symlinked_files {
            if let Some(file_data) = self.path_to_hash.get(dest) {
                self.path_to_hash.insert(source.clone(), file_data.clone());
            }
        }

        println!("ArchiveIndex: found {} zip files, {} symlinked dirs, {} symlinked files, {} blocked files", self.hash_to_file.len(), self.symlinked_dirs.len(), symlinked_files.len(), self.blocked_files.len());

        Ok(())
    }
}