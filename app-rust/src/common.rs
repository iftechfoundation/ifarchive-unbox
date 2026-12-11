/*

IF Archive common constants and functions
=========================================

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

use std::sync::LazyLock;

use regex::Regex;

/** Is a file path for a supported zip format? */
pub fn supported_zip_format(path: &str) -> bool {
    let suffix = path[(path.len().saturating_sub(7))..].to_lowercase();
    if suffix.ends_with(".tar.gz")
    || suffix.ends_with(".tar.z")
    || suffix.ends_with(".tgz")
    || suffix.ends_with(".zip") {
        return true
    }
    false
}

/** Valid IF Archive URL domains */
pub static VALID_ORIGINS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(https?://(mirror\.|www\.)?ifarchive\.org)?/").unwrap());