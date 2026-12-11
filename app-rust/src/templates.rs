/*

IF Archive Unboxing server templates
====================================

Copyright (c) 2026 Dannii Willis
MIT licenced
https://github.com/iftechfoundation/ifarchive-unbox

*/

use handlebars::Handlebars;

pub fn setup_templates<'a>() -> Handlebars<'a> {
    let mut handlebars = Handlebars::new();
    handlebars.set_strict_mode(true);
    handlebars.register_template_string("index", include_str!("templates/index.hbs")).unwrap();
    handlebars.register_template_string("wrapper", include_str!("templates/wrapper.hbs")).unwrap();
    handlebars
}