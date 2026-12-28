//! A remote's address: whatever is recognised gives web addresses on that host, without the
//! sign-in the remote may carry.
#![no_main]

use canopy_core::forge::Forge;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|url: &str| {
    let hosts = ["git.example.com".to_owned()];
    if let Some(forge) = Forge::parse(url, &hosts) {
        let web = forge.web_url();
        assert!(
            web.starts_with("https://") || web.starts_with("http://"),
            "{web}"
        );
        assert!(!web.contains('@'), "{web}");
        assert!(!web.chars().any(char::is_whitespace), "{web}");
    }
});
