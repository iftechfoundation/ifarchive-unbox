/*

IF Archive Unboxing server templates
====================================

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

use handlebars::Handlebars;
use handlebars::handlebars_helper;

pub fn setup_templates<'a>() -> Handlebars<'a> {
    let mut handlebars = Handlebars::new();
    handlebars.set_strict_mode(true);
    handlebars.register_helper("is_unsafe_filetype", Box::new(is_unsafe_filetype));
    handlebars.register_template_string("index", include_str!("templates/index.hbs")).unwrap();
    handlebars.register_template_string("list", include_str!("templates/list.hbs")).unwrap();
    handlebars.register_template_string("url", include_str!("templates/url.hbs")).unwrap();
    handlebars.register_template_string("wrapper", include_str!("templates/wrapper.hbs")).unwrap();
    handlebars
}

handlebars_helper!(is_unsafe_filetype: |subdomains: bool, path: str| if subdomains {
    path.ends_with("htm")
    || path.ends_with("html")
    || path.ends_with("svg")
} else {false});