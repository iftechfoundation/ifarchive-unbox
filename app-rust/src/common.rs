/*

IF Archive common constants and functions
=========================================

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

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