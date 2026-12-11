//! Treats arbitrary bytes as a crash dump and reads it, as opening a `.dmp`
//! file does. Lists stay within their caps, and module names never hold a
//! control character, which could start a row of the summary.

#![no_main]

use libfuzzer_sys::fuzz_target;
use std::io::Cursor;
use tv_engine::dumps::{Dump, MAX_MODULES};

fuzz_target!(|data: &[u8]| {
    let Ok(dump) = Dump::read(Cursor::new(data)) else {
        return;
    };
    assert!(dump.modules.len() <= MAX_MODULES);
    for module in &dump.modules {
        assert!(!module.name.chars().any(char::is_control));
        let _ = module.file_name();
        let _ = module.version_text();
    }
    if let Some(exception) = &dump.exception {
        assert!(exception.parameters.len() <= 15);
        let _ = dump.module_at(exception.address);
    }
    let _ = dump.program();
});
