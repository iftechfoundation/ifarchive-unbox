/*

Process the IF Archive's index
==============================

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

use std::borrow::Cow;
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use ahash::{AHashMap, AHashSet};
use http::{header, StatusCode};
use reqwest::Client;
use serde::Deserialize;
use smart_default::SmartDefault;
use tokio::{fs, task, time};

use super::*;

const INDEX_ETAG_PATH: &str = "data/archive-etag.txt";
const INDEX_XML_PATH: &str = "data/Master-Index.xml";

#[derive(Clone, Default)]
pub struct ArchiveIndex(Arc<RwLock<ArchiveIndexInner>>);

pub type ArchiveIndexHashToFile = AHashMap<FileHash, ArchiveIndexFileData>;
pub type ArchiveIndexUpdateCallback = Box<dyn Fn(&ArchiveIndexHashToFile) + Send + Sync>;
type ParseXmlResults = (AHashSet<FileHash>, ArchiveIndexHashToFile, AHashMap<String, ArchiveIndexFileData>, Vec<(String, String)>);

#[derive(SmartDefault)]
pub struct ArchiveIndexInner {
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

#[derive(Clone, Debug)]
pub struct ArchiveIndexFileData {
    pub hash: FileHash,
    pub path: String,
    pub timestamp: u64,
}

impl ArchiveIndex {
    pub async fn new(client: &Client, options: &UnboxerOptions) -> Result<ArchiveIndex, UnboxerError> {
        let mut etag: String = String::new();

        // Check if we have a saved copy of the index, and if it's out of date
        if fs::try_exists(INDEX_XML_PATH).await? && fs::try_exists(INDEX_ETAG_PATH).await? {
            etag = fs::read_to_string(INDEX_ETAG_PATH).await?;
        }

        let index = ArchiveIndex(Arc::new(RwLock::new(ArchiveIndexInner {
            client: client.clone(),
            etag,
            index_url: options.index.index_url.clone(),
            ..Default::default()
        })));

        index.check_for_updates(true).await?;

        // Set up a timer to check the index periodically
        let shared = index.clone();
        let duration = Duration::from_mins(options.index.recheck_period);
        // Use interval_at so that we can avoid the immediate trigger that interval has
        let mut interval = time::interval_at(time::Instant::now() + duration, duration);
        interval.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
        task::spawn(async move {
            loop {
                interval.tick().await;
                let _ = shared.check_for_updates(false).await;
            }
        });

        Ok(index)
    }

    /** Check if the IF Archive's Master-Index.xml has been updated */
    pub async fn check_for_updates(&self, startup: bool) -> Result<bool, UnboxerError> {
        let (client, original_etag, index_url) = {
            let locked_self = self.read()?;
            (locked_self.client.clone(), locked_self.etag.clone(), locked_self.index_url.clone())
        };

        // It would be nice to make a conditional (If-None-Match) request to Master-Index.xml, but the archive ignores the header!
        // So instead we'll just make a head request
        let response = client.head(&index_url).send().await?;

        let status = response.status();
        if status != StatusCode::OK {
            println!("ArchiveIndex: Master-Index.xml had unexpected status! {}", status);
            return Err(UnboxerError::MasterIndexUnexpectedStatus {code: status});
        }

        // Check the ETag
        let Some(etag) = response.headers().get(header::ETAG) else {
            return Err(UnboxerError::MasterIndexNoETag);
        };
        let etag = etag.to_str()?;
        let master_index = if etag == original_etag {
            // When starting up we must parse the stored XML from data/
            if startup {
                fs::read_to_string(INDEX_XML_PATH).await?
            }
            else {
                return Ok(false);
            }
        }
        else {
            // It's changed, so download it again
            println!("ArchiveIndex: Master-Index.xml has changed! Updating the index for ETag: {}", etag);
            client.get(&index_url).send().await?.text().await?
        };

        // Parse the XML
        let (blocked_files, hash_to_file, path_to_hash, symlinked_dirs) = Self::parse_xml(&master_index)?;

        // Write the files back
        fs::write(INDEX_ETAG_PATH, etag).await?;
        fs::write(INDEX_XML_PATH, &master_index).await?;

        // We can now lock and update ourself
        let mut locked_self = self.write()?;

        // Tell the ZipCache to update itself
        (locked_self.update_callback)(&hash_to_file);

        locked_self.etag = etag.to_string();
        locked_self.blocked_files = blocked_files;
        locked_self.hash_to_file = hash_to_file;
        locked_self.path_to_hash = path_to_hash;
        locked_self.symlinked_dirs = symlinked_dirs;

        Ok(true)
    }

    pub fn set_callback(&self, callback: ArchiveIndexUpdateCallback) {
        self.write().unwrap().update_callback = callback;
    }

    /** Parse Master-Index.xml to extract the information we need from it */
    fn parse_xml(data: &str) -> Result<ParseXmlResults, UnboxerError> {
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

        let mut blocked_files = AHashSet::new();
        let mut hash_to_file = AHashMap::new();
        let mut path_to_hash = AHashMap::new();
        let mut symlinked_dirs = Vec::new();
        let mut symlinked_files = AHashMap::new();

        let parsed_data: MasterIndex = quick_xml::de::from_str(data)?;

        // Process each <file> record
        for file in parsed_data.file {
            // Trim if-archive/ from the path
            let file_path = &file.path[11..];
            // Handle symlinks
            if let Some(symlink) = file.symlink {
                match symlink {
                    Symlink::Dir {name} => {
                        symlinked_dirs.push((file_path.to_string(), name[11..].to_string()));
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
                hash_to_file.insert(hash, file_data.clone());
                path_to_hash.insert(file_path.to_string(), file_data);

                if let Some(metadata) = file.metadata {
                    for item in metadata.item {
                        if item.key == "unbox-block" && item.value.first().is_some_and(|value| value == "true") {
                            blocked_files.insert(hash);
                        }
                    }
                }
            }
        }

        // Insert references for the symlinked files into path_to_hash
        for (source, dest) in &symlinked_files {
            if let Some(file_data) = path_to_hash.get(dest) {
                path_to_hash.insert(source.clone(), file_data.clone());
            }
        }

        println!("ArchiveIndex: found {} zip files, {} symlinked dirs, {} symlinked files, {} blocked files", hash_to_file.len(), symlinked_dirs.len(), symlinked_files.len(), blocked_files.len());

        Ok((blocked_files, hash_to_file, path_to_hash, symlinked_dirs))
    }
}

impl Deref for ArchiveIndex {
    type Target = Arc<RwLock<ArchiveIndexInner>>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

#[cfg(test)]
pub mod test {
    use rstest::*;
    use super::*;

    /** A static archive index that doesn't check for updates */
    #[fixture]
    pub fn test_archive_index_static() -> ArchiveIndex {
        let (blocked_files, hash_to_file, path_to_hash, symlinked_dirs) = ArchiveIndex::parse_xml(include_str!("../../test/test-files/Master-Index.xml")).unwrap();

        ArchiveIndex(Arc::new(RwLock::new(ArchiveIndexInner {
            blocked_files,
            hash_to_file,
            path_to_hash,
            symlinked_dirs,
            ..Default::default()
        })))
    }
}