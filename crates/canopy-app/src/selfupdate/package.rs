//! Whether this copy came in a package, whose manager then updates it. The packages hold the same
//! program as the release archives; `packaging/linux/package.py` puts a marker beside it,
//! `<prefix>/lib/canopy/package` for `<prefix>/bin/canopy`, that names the kind.

use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::OnceLock;

/// The longest marker read; a longer file is not one.
const MARKER_BYTES: u64 = 64;

/// How a packaged copy is updated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Package {
    /// By the system's package manager.
    Manager,
    /// By hand: nothing updates an `AppImage`.
    AppImage,
}

impl Package {
    /// What Settings → Updates says instead of offering an update.
    pub fn how(self) -> &'static str {
        match self {
            Self::Manager => "Your package manager updates this copy of Canopy.",
            Self::AppImage => {
                "This copy of Canopy is an AppImage, which does not update itself. Download a newer \
                 one from canopy.necturalabs.com."
            }
        }
    }
}

/// The package this program came in, if any.
pub fn current() -> Option<Package> {
    static CURRENT: OnceLock<Option<Package>> = OnceLock::new();
    *CURRENT.get_or_init(|| {
        let exe = fs::canonicalize(std::env::current_exe().ok()?).ok()?;
        of(&exe)
    })
}

/// The package `exe` came in. A marker that names no known kind still means a package: whoever
/// built it wants no second copy installed by Canopy's own installer.
fn of(exe: &Path) -> Option<Package> {
    let prefix = exe.parent().filter(|dir| dir.ends_with("bin"))?.parent()?;
    let marker = prefix.join("lib").join("canopy").join("package");
    let mut kind = String::new();
    fs::File::open(marker)
        .ok()?
        .take(MARKER_BYTES)
        .read_to_string(&mut kind)
        .ok()?;
    Some(if kind.trim() == "appimage" {
        Package::AppImage
    } else {
        Package::Manager
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_marker_beside_the_program_names_the_package() {
        let dir = tempfile::tempdir().expect("a prefix");
        let exe = dir.path().join("bin").join("canopy");
        let lib = dir.path().join("lib").join("canopy");
        fs::create_dir_all(&lib).expect("lib");
        assert_eq!(of(&exe), None, "no marker");
        for (kind, package) in [
            ("deb\n", Package::Manager),
            ("rpm\n", Package::Manager),
            ("aur\n", Package::Manager),
            ("appimage\n", Package::AppImage),
            ("", Package::Manager),
        ] {
            fs::write(lib.join("package"), kind).expect("marker");
            assert_eq!(of(&exe), Some(package), "{kind:?}");
        }
        // Only for a program in a `bin` folder: a build folder has none.
        assert_eq!(of(&dir.path().join("debug").join("canopy")), None);
        assert_eq!(current(), None, "the tests run from no package");
    }
}
