//! A file with conflict markers, as git leaves it: any text parses, and a file nobody has resolved
//! anything in is written back byte for byte.
#![no_main]

use canopy_core::conflict::{Choice, ConflictFile};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| {
    let file = ConflictFile::parse(text);
    let count = file.conflicts();
    assert_eq!(file.render(&[]), text, "an untouched file changed");
    for choice in [Choice::Ours, Choice::Theirs] {
        let choices = vec![Some(choice); count];
        let _resolved = file.render(&choices);
    }
});
