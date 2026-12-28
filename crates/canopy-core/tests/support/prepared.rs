//! Setting up test repositories without a git process for each step. A process takes tens of
//! milliseconds to start on Windows and macOS, and a matrix of cases starts thousands.

use std::fs;
use std::io::Write;
use std::path::Path;

/// Adds `settings` to the configuration of the repository at `repo`, as `git config <key>
/// <value>` would for keys it does not hold yet, and checks that they read back.
#[expect(
    clippy::expect_used,
    reason = "a failure to set up the repository fails the test"
)]
pub(crate) fn configure(repo: &Path, settings: &[(&str, &str)]) {
    if settings.is_empty() {
        return;
    }
    let mut text = Vec::new();
    for (key, value) in settings {
        let (section, name) = key.rsplit_once('.').expect("section.name");
        let header = section.split_once('.').map_or_else(
            || format!("[{section}]"),
            |(section, sub)| format!("[{section} \"{sub}\"]"),
        );
        assert!(
            !format!("{key}{value}").contains(['"', '\\', '#', ';', '\n'])
                && value.trim() == *value,
            "{key}={value} needs quoting: use git config"
        );
        writeln!(text, "{header}\n\t{name} = {value}").expect("write to memory");
    }
    let file = repo.join(".git").join("config");
    fs::OpenOptions::new()
        .append(true)
        .open(&file)
        .and_then(|mut f| f.write_all(&text))
        .expect("write the repository's configuration");
    let written = git2::Config::open(&file).expect("read the repository's configuration");
    for (key, value) in settings {
        assert_eq!(&written.get_string(key).expect("a value"), value, "{key}");
    }
}

/// Copies the folder `from`, repositories included, to `to`. Close every handle on them first,
/// so nothing holds a file while it is copied.
#[expect(
    clippy::expect_used,
    reason = "a failure to set up the repository fails the test"
)]
pub(crate) fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("mkdir");
    for entry in fs::read_dir(from).expect("read dir") {
        let entry = entry.expect("entry");
        let name = entry.file_name();
        // Git's sample hooks do nothing. The lock belongs to the housekeeping git leaves running
        // after a command returns, and can go while the folder is read.
        if name == "maintenance.lock" || Path::new(&name).extension().is_some_and(|e| e == "sample")
        {
            continue;
        }
        let target = to.join(name);
        if entry.file_type().expect("file type").is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).expect("copy");
        }
    }
}
