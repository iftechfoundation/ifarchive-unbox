/*

IF Archive Unboxing server templates
====================================

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

use handlebars::{Handlebars, handlebars_helper, html_escape};
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};

use super::*;

pub fn setup_templates<'a>() -> Handlebars<'a> {
    let mut handlebars = Handlebars::new();
    handlebars.set_strict_mode(true);
    handlebars.register_helper("encode_path", Box::new(encode_path));
    handlebars.register_helper("is_unsafe_filetype", Box::new(is_unsafe_filetype));
    handlebars.register_template_string("index", include_str!("templates/index.hbs")).unwrap();
    handlebars.register_template_string("list", include_str!("templates/list.hbs")).unwrap();
    handlebars.register_template_string("url", include_str!("templates/url.hbs")).unwrap();
    handlebars.register_template_string("wrapper", include_str!("templates/wrapper.hbs")).unwrap();
    handlebars
}

const FILE_PATH_SET: &AsciiSet = &CONTROLS.add(b' ').add(b'%').add(b'#').add(b'\'').add(b'?');
handlebars_helper!(encode_path: |path: str| html_escape(&utf8_percent_encode(path, FILE_PATH_SET).to_string()));

handlebars_helper!(is_unsafe_filetype: |subdomains: bool, path: str| subdomains && UNSAFE_FILES.is_match(path));