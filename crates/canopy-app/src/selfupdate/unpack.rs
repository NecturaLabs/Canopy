//! Unpacking a release archive: the tar.gz of Linux and macOS, the zip of Windows.
//!
//! The archive's SHA-256 is checked before this runs. All the same nothing here trusts its
//! content: only regular files and folders under the archive's one top folder are accepted, every
//! file is written here (never by a library), never over another one, and never beyond the size
//! its header announces. The zip reader knows what the release workflow writes (stored and
//! deflated entries, no encryption, no zip64) and refuses the rest.

use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

use super::{io_err, set_mode};

/// Largest total of the files unpacked from an archive.
const MAX_UNPACKED: u64 = 768 * 1024 * 1024;
/// Most entries an archive may hold.
const MAX_ENTRIES: usize = 4096;
/// Any of the three execute bits of a Unix mode.
const EXECUTABLE: u32 = 0o111;

/// Unpacks `archive` into the new folder `dest`: a zip when its name says so, else a tar.gz. Only
/// regular files and folders under the one top folder `top` are accepted; a link, a special file,
/// an absolute or `..` path, a second top folder or a size or count over the limits ends the
/// unpacking.
pub(super) fn unpack(archive: &Path, dest: &Path, top: &str) -> Result<(), String> {
    let file = fs::File::open(archive).map_err(|e| io_err("could not open", archive, &e))?;
    let mut into = Destination {
        dest,
        top,
        count: 0,
        total: 0,
    };
    if archive.extension().is_some_and(|ext| ext == "zip") {
        zip(file, &mut into)
    } else {
        tar_gz(file, &mut into)
    }
}

/// Where the entries go, and how much has arrived.
struct Destination<'a> {
    dest: &'a Path,
    top: &'a str,
    count: usize,
    total: u64,
}

impl Destination<'_> {
    /// Counts one more entry.
    fn entry(&mut self) -> Result<(), String> {
        self.count += 1;
        if self.count > MAX_ENTRIES {
            return Err("the archive holds too many files".to_owned());
        }
        Ok(())
    }

    /// The path of entry `path` under the destination, and how many names it has.
    fn place(&self, path: &Path) -> Result<(PathBuf, usize), String> {
        let mut parts = Vec::new();
        for component in path.components() {
            match component {
                Component::Normal(name) => parts.push(name),
                Component::CurDir => {}
                _ => {
                    return Err(format!(
                        "the archive has an unsafe path: {}",
                        path.display()
                    ));
                }
            }
        }
        if parts
            .first()
            .is_none_or(|first| *first != std::ffi::OsStr::new(self.top))
        {
            return Err(format!(
                "the archive holds {} outside {}/",
                path.display(),
                self.top
            ));
        }
        let target = parts
            .iter()
            .fold(self.dest.to_path_buf(), |p, part| p.join(part));
        Ok((target, parts.len()))
    }

    fn folder(&self, path: &Path) -> Result<(), String> {
        let (target, _) = self.place(path)?;
        fs::create_dir_all(&target).map_err(|e| io_err("could not create", &target, &e))
    }

    /// Writes entry `path` from `content`, which must be `size` bytes long.
    fn file(
        &mut self,
        path: &Path,
        size: u64,
        executable: bool,
        content: &mut dyn Read,
    ) -> Result<(), String> {
        let (target, names) = self.place(path)?;
        if names < 2 {
            return Err(format!(
                "{} is a file where {}/ should be",
                path.display(),
                self.top
            ));
        }
        self.total = self.total.saturating_add(size);
        if self.total > MAX_UNPACKED {
            return Err("the archive unpacks to more than is allowed".to_owned());
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| io_err("could not create", parent, &e))?;
        }
        let mut out = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .map_err(|e| io_err("could not create", &target, &e))?;
        // Never more than the header announced, so a lying archive cannot fill the disk.
        let copied = io::copy(&mut content.take(size), &mut out)
            .map_err(|e| io_err("could not write", &target, &e))?;
        if copied != size {
            return Err(format!(
                "{} is shorter than the archive says",
                path.display()
            ));
        }
        out.flush()
            .map_err(|e| io_err("could not write", &target, &e))?;
        drop(out);
        set_mode(&target, if executable { 0o755 } else { 0o644 })
            .map_err(|e| io_err("could not set the mode of", &target, &e))
    }
}

fn link_or_special(path: &Path) -> String {
    format!(
        "the archive holds a link or special file: {}",
        path.display()
    )
}

fn tar_gz(file: fs::File, into: &mut Destination<'_>) -> Result<(), String> {
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(io::BufReader::new(file)));
    let entries = tar
        .entries()
        .map_err(|e| format!("could not read the archive: {e}"))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| format!("could not read the archive: {e}"))?;
        into.entry()?;
        let kind = entry.header().entry_type();
        if matches!(
            kind,
            tar::EntryType::XGlobalHeader | tar::EntryType::XHeader
        ) {
            continue;
        }
        let path = entry
            .path()
            .map_err(|e| format!("the archive has a bad file name: {e}"))?
            .into_owned();
        if kind.is_dir() {
            into.folder(&path)?;
        } else if kind == tar::EntryType::Regular {
            let size = entry.header().size().unwrap_or(u64::MAX);
            let executable = entry.header().mode().unwrap_or(0) & EXECUTABLE != 0;
            into.file(&path, size, executable, &mut entry)?;
        } else {
            // The path first: one that leaves the folder is the worse of the two.
            into.place(&path)?;
            return Err(link_or_special(&path));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Zip

/// The end-of-central-directory record, and the longest comment that may follow it.
const END_SIGNATURE: [u8; 4] = *b"PK\x05\x06";
const END_LEN: usize = 22;
const MAX_COMMENT: usize = 0xFFFF;
/// An entry's header in the central directory, and the one before its data.
const CENTRAL_SIGNATURE: [u8; 4] = *b"PK\x01\x02";
const CENTRAL_LEN: usize = 46;
const LOCAL_SIGNATURE: [u8; 4] = *b"PK\x03\x04";
const LOCAL_LEN: usize = 30;
/// The central directory of [`MAX_ENTRIES`] entries is far smaller than this.
const MAX_CENTRAL: u64 = 4 * 1024 * 1024;
/// The compression methods read.
const STORED: u16 = 0;
const DEFLATED: u16 = 8;
/// General purpose flag: the entry is encrypted.
const ENCRYPTED: u16 = 1;
/// In an entry's external attributes: the Unix file type (a symbolic link) in the high half, and
/// Windows' reparse point attribute in the low one.
const UNIX_TYPE: u32 = 0xF000;
const UNIX_LINK: u32 = 0xA000;
const REPARSE_POINT: u32 = 0x400;

/// One entry of the central directory.
struct ZipEntry {
    name: String,
    method: u16,
    flags: u16,
    crc: u32,
    packed: u64,
    size: u64,
    attributes: u32,
    offset: u64,
}

fn bad_zip(why: &str) -> String {
    format!("could not read the archive: {why}")
}

/// The little-endian number of `N` bytes at `at`, as a `u32`.
fn number<const N: usize>(bytes: &[u8], at: usize) -> Result<u32, String> {
    bytes
        .get(at..at + N)
        .map(|field| {
            field
                .iter()
                .rev()
                .fold(0, |value, byte| (value << 8) | u32::from(*byte))
        })
        .ok_or_else(|| bad_zip("a header is cut short"))
}

fn short(bytes: &[u8], at: usize) -> Result<u16, String> {
    number::<2>(bytes, at)?
        .try_into()
        .map_err(|e| bad_zip(&format!("{e}")))
}

fn long(bytes: &[u8], at: usize) -> Result<u32, String> {
    number::<4>(bytes, at)
}

/// The entries the archive's central directory lists.
fn zip_entries(file: &mut fs::File) -> Result<Vec<ZipEntry>, String> {
    let io = |e: io::Error| bad_zip(&e.to_string());
    let len = file.metadata().map_err(io)?.len();
    let tail_len = len.min((END_LEN + MAX_COMMENT) as u64);
    file.seek(SeekFrom::Start(len - tail_len)).map_err(io)?;
    let mut tail = Vec::new();
    file.take(tail_len).read_to_end(&mut tail).map_err(io)?;
    // The record nearest the end whose comment ends where the file does.
    let end = (0..=tail.len().saturating_sub(END_LEN))
        .rev()
        .find(|&at| {
            tail[at..].starts_with(&END_SIGNATURE)
                && short(&tail, at + 20)
                    .is_ok_and(|comment| at + END_LEN + usize::from(comment) == tail.len())
        })
        .ok_or_else(|| bad_zip("it is not a zip archive"))?;
    let record = &tail[end..];
    let (count, count_here) = (short(record, 10)?, short(record, 8)?);
    let (size, offset) = (long(record, 12)?, long(record, 16)?);
    if count != count_here || short(record, 4)? != 0 || short(record, 6)? != 0 {
        return Err(bad_zip("it is split over several files"));
    }
    if count == u16::MAX || size == u32::MAX || offset == u32::MAX {
        return Err(bad_zip("it is a zip64 archive"));
    }
    if usize::from(count) > MAX_ENTRIES || u64::from(size) > MAX_CENTRAL {
        return Err("the archive holds too many files".to_owned());
    }
    file.seek(SeekFrom::Start(offset.into())).map_err(io)?;
    let mut central = Vec::new();
    file.take(size.into())
        .read_to_end(&mut central)
        .map_err(io)?;
    let mut entries = Vec::new();
    let mut rest = central.as_slice();
    for _ in 0..count {
        if !rest.starts_with(&CENTRAL_SIGNATURE) {
            return Err(bad_zip("its list of files is damaged"));
        }
        let name_len = usize::from(short(rest, 28)?);
        let skip =
            CENTRAL_LEN + name_len + usize::from(short(rest, 30)?) + usize::from(short(rest, 32)?);
        let name = rest
            .get(CENTRAL_LEN..CENTRAL_LEN + name_len)
            .and_then(|name| std::str::from_utf8(name).ok())
            .ok_or_else(|| "the archive has a bad file name".to_owned())?;
        entries.push(ZipEntry {
            name: name.to_owned(),
            flags: short(rest, 8)?,
            method: short(rest, 10)?,
            crc: long(rest, 16)?,
            packed: long(rest, 20)?.into(),
            size: long(rest, 24)?.into(),
            attributes: long(rest, 38)?,
            offset: long(rest, 42)?.into(),
        });
        rest = rest
            .get(skip..)
            .ok_or_else(|| bad_zip("its list of files is cut short"))?;
    }
    Ok(entries)
}

/// Moves `file` to the data of `entry`, past the header in front of it, which must name the same
/// file.
fn seek_to_data(file: &mut fs::File, entry: &ZipEntry) -> Result<(), String> {
    let io = |e: io::Error| bad_zip(&e.to_string());
    file.seek(SeekFrom::Start(entry.offset)).map_err(io)?;
    let mut header = [0u8; LOCAL_LEN];
    file.read_exact(&mut header).map_err(io)?;
    let name_len = usize::from(short(&header, 26)?);
    let mut name = vec![0u8; name_len];
    file.read_exact(&mut name).map_err(io)?;
    if !header.starts_with(&LOCAL_SIGNATURE)
        || name != entry.name.as_bytes()
        || short(&header, 8)? != entry.method
    {
        return Err(bad_zip("a file's header does not match the list of files"));
    }
    file.seek(SeekFrom::Current(short(&header, 28)?.into()))
        .map_err(io)?;
    Ok(())
}

fn zip(mut file: fs::File, into: &mut Destination<'_>) -> Result<(), String> {
    for entry in zip_entries(&mut file)? {
        into.entry()?;
        let path = Path::new(&entry.name);
        // Names Windows would read as something other than folders and a file: another drive, a
        // stream of a file, a separator the check of the path would not see elsewhere.
        if entry.name.contains(['\\', ':', '\0']) {
            return Err(format!(
                "the archive has an unsafe path: {}",
                path.display()
            ));
        }
        let unix_type = (entry.attributes >> 16) & UNIX_TYPE;
        if unix_type == UNIX_LINK || entry.attributes & REPARSE_POINT != 0 {
            into.place(path)?;
            return Err(link_or_special(path));
        }
        if entry.flags & ENCRYPTED != 0 {
            return Err(bad_zip("it is encrypted"));
        }
        if entry.name.ends_with('/') {
            into.folder(path)?;
            continue;
        }
        seek_to_data(&mut file, &entry)?;
        let packed = io::BufReader::new((&mut file).take(entry.packed));
        let content: Box<dyn Read + '_> = match entry.method {
            STORED => Box::new(packed),
            DEFLATED => Box::new(flate2::bufread::DeflateDecoder::new(packed)),
            _ => return Err(bad_zip("a file is packed in a way Canopy does not read")),
        };
        let mut content = flate2::CrcReader::new(content);
        into.file(path, entry.size, false, &mut content)?;
        if content.crc().sum() != entry.crc {
            return Err(format!("{} is damaged in the archive", path.display()));
        }
    }
    Ok(())
}
