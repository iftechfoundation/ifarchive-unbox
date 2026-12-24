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
use smart_default::SmartDefault;

const OPTIONS_JSON_PATH: &str = "data/options.json";

#[derive(Clone, Debug, Deserialize, SmartDefault)]
#[serde(default)]
pub struct UnboxerOptions {
    #[default = "https://ifarchive.org/"]
    pub archive_url: String,
    pub cache: UnboxerOptionsCache,
    pub domain: String,
    pub index: UnboxerOptionsIndex,
    #[default = true]
    pub subdomains: bool,
    #[default = true]
    pub open_file_of_same_type: bool,
}

#[derive(Clone, Debug, Deserialize, SmartDefault)]
#[serde(default)]
pub struct UnboxerOptionsCache {
    /** Maximum cache size in bytes */
    #[default = 1_000_000_000] // 1 GB
    pub max_size: usize,
    #[default = 1] // 1 GB
    /** Default HTTP cache lifetime in seconds */
    pub max_age: u32,
}

#[derive(Clone, Debug, Deserialize, SmartDefault)]
#[serde(default)]
pub struct UnboxerOptionsIndex {
    #[default = "https://ifarchive.org/indexes/Master-Index.xml"]
    pub index_url: String,
    pub recheck_key: Option<String>,
    #[default = 5]
    /** Cache rechecking period in minutes */
    pub recheck_period: u64,
}

pub fn load_options_from_file() -> Result<UnboxerOptions, Box<dyn Error>> {
    let file = File::open(OPTIONS_JSON_PATH)?;
    let reader = BufReader::new(file);
    let options = serde_json::from_reader(reader)?;
    Ok(options)
}

#[cfg(test)]
mod tests {
    use super::UnboxerOptions;

    #[test]
    fn explicit_cache_max_age_is_preserved() {
        let options: UnboxerOptions = serde_json::from_str(
            r#"{"domain":"localhost","cache":{"max_age":300}}"#,
        ).unwrap();
        assert_eq!(options.cache.max_age, 300);
    }
}
