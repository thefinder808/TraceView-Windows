//! Treats arbitrary bytes as a zip: lists its files and unpacks every one,
//! as the command line does with a zip of logs, but into nothing and with a
//! small limit, so a zip bomb is cut short quickly. Names must never lead
//! outside the zip or hold control characters.

#![no_main]

use libfuzzer_sys::fuzz_target;
use std::io::{self, Cursor};
use tv_engine::zips::Zip;

fuzz_target!(|data: &[u8]| {
    let Ok(mut zip) = Zip::open(Cursor::new(data)) else {
        return;
    };
    for entry in zip.entries() {
        assert!(!entry.name.is_empty());
        assert!(!entry.name.split('\\').any(|part| part == ".." || part.is_empty()));
        assert!(!entry.name.chars().any(char::is_control));
        if let Ok(size) = zip.unpack(entry.index, &mut io::sink(), 1 << 20) {
            assert!(size <= 1 << 20);
        }
    }
});
