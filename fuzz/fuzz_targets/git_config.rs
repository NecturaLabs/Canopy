//! What `git config -z --show-origin` prints, whose values come from files anyone can write, and an
//! LFS pointer file.
#![no_main]

use std::path::Path;

use canopy_core::config::{self, Query};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    for with_scope in [true, false] {
        let root = Path::new("/repo");
        let _entries = config::parse(data, Query::Get("user.name"), with_scope, root);
        let _entries = config::parse(data, Query::Matching("^user"), with_scope, root);
    }
    let _pointer = canopy_core::lfs::LfsPointer::parse(data);
});
