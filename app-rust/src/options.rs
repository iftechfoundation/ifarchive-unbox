/*

IF Archive Unboxing server: Options
===================================

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

use std::error::Error;
use std::fs::File;
use std::io::BufReader;

use serde::Deserialize;

const OPTIONS_JSON_PATH: &str = "data/options.json";

#[derive(Clone, Debug, Default, Deserialize)]
pub struct UnboxerOptions {
    #[serde(default = "default_archive_url")]
    pub archive_url: String,
    #[serde(default)]
    pub cache: UnboxerOptionsCache,
    pub domain: String,
    #[serde(default)]
    pub index: UnboxerOptionsIndex,
    #[serde(default)]
    pub subdomains: bool,
    #[serde(default)]
    pub open_file_of_same_type: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct UnboxerOptionsCache {
    pub max_size: usize,
    pub max_age: u32, // Default HTTP cache lifetime in seconds
}

impl Default for UnboxerOptionsCache {
    fn default() -> Self {
        UnboxerOptionsCache {
            max_size: 1_000_000_000, // 1 GB
            max_age: 300,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct UnboxerOptionsIndex {
    pub index_url: String,
    pub recheck_key: Option<String>,
    pub recheck_period: u64,
}

impl Default for UnboxerOptionsIndex {
    fn default() -> Self {
        UnboxerOptionsIndex {
            index_url: String::from("https://ifarchive.org/indexes/Master-Index.xml"),
            recheck_key: None,
            recheck_period: 5,
        }
    }
}

pub fn load_options_from_file() -> Result<UnboxerOptions, Box<dyn Error>> {
    let file = File::open(OPTIONS_JSON_PATH)?;
    let reader = BufReader::new(file);
    let options = serde_json::from_reader(reader)?;
    Ok(options)
}

fn default_archive_url() -> String {
    String::from("https://ifarchive.org/")
}