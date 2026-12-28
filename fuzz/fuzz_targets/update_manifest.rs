//! The update manifest and its signature, as the feed answers: nothing unsigned is ever accepted.
#![no_main]

use canopy_hosting::updates::{UpdateManifest, verify_manifest};
use libfuzzer_sys::fuzz_target;

const KEY: &str = include_str!("../../packaging/update-signing.pub");

fuzz_target!(|data: &[u8]| {
    let _manifest = UpdateManifest::parse(data);
    let cut = data.iter().position(|b| *b == 0).unwrap_or(data.len());
    let (manifest, signature) = data.split_at(cut);
    let key = KEY.lines().last().unwrap_or_default();
    assert!(
        verify_manifest(manifest, signature, &[key], "latest").is_err(),
        "an update signed by nobody was accepted"
    );
});
