//! libFuzzer target: MOBI parser entry points.
//!
//! Exercises the same surface as `crates/formats/src/fuzz_tests.rs`
//! (`run_mobi`): probe + metadata + cover + TOC under the default
//! `ParseLimits`. Never panics on hostile input (all `Result`s are
//! accepted). Coverage-guided follow-on to the existing proptest
//! hostile-input round.

#![no_main]

use lgl_formats::{FormatHandler, MobiHandler, ParseLimits};
use std::io::Cursor;

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    let limits = ParseLimits::default();
    let handler = MobiHandler::new(limits);
    let _ = handler.probe(data);
    let mut cur = Cursor::new(data);
    let _ = handler.extract_metadata(&mut cur);
    let mut cur = Cursor::new(data);
    let _ = handler.extract_cover(&mut cur);
    let mut cur = Cursor::new(data);
    let _ = handler.read_toc(&mut cur);
});
