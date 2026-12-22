//! Bounded local reads for raster diffs. Decoding belongs to the application worker.

use std::path::Path;

use git2::{ErrorCode, FileMode, Oid, Tree};

use crate::{DiffSource, MissingObjects, Repo, Result, diff, lfs, paths};

/// Maximum encoded size per side of an image preview.
const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;

/// One side of an image diff, without guessing a raster format from its name.
#[derive(Debug, PartialEq, Eq)]
pub enum ImageSide {
    /// The file did not exist on this side.
    Absent,
    /// Local bytes for the caller to decode.
    Bytes(Vec<u8>),
    /// Reading this side would exceed the encoded byte limit.
    TooLarge,
    /// Not a readable regular file (including a symbolic link).
    Unreadable,
}

/// The old and new sides of a local image preview.
#[derive(Debug, PartialEq, Eq)]
pub struct ImageSides {
    pub old: ImageSide,
    pub new: ImageSide,
}

impl Repo {
    /// Reads the raw sides of a selected image path without applying filters.
    /// `None` leaves Git LFS paths to the ordinary diff. Only `MissingObjects::Download`
    /// permits Git to fetch missing partial-clone objects; normal previews use `Fail`.
    pub fn image_sides(
        &self,
        source: DiffSource,
        path: &str,
        old_path: Option<&str>,
        missing: MissingObjects,
    ) -> Result<Option<ImageSides>> {
        let new = paths::check_relative(path)?;
        let old = paths::check_relative(old_path.unwrap_or(path))?;
        if lfs::is_lfs(self.git(), new) || (new != old && lfs::is_lfs(self.git(), old)) {
            return Ok(None);
        }
        self.read_diff(&source, path, old_path, missing, || {
            let (old, new) = match source {
                DiffSource::Unstaged => {
                    (self.image_from_index(old)?, self.image_from_workdir(path))
                }
                DiffSource::Staged => {
                    let head = match self.git().head() {
                        Ok(head) => Some(head.peel_to_commit()?.tree()?),
                        Err(err) if err.code() == ErrorCode::UnbornBranch => None,
                        Err(err) => return Err(err.into()),
                    };
                    (
                        self.image_from_tree(head.as_ref(), old)?,
                        self.image_from_index(new)?,
                    )
                }
                DiffSource::Commit(oid) => {
                    let commit = self.git().find_commit(oid)?;
                    let parent = commit
                        .parent_ids()
                        .next()
                        .map(|oid| self.git().find_commit(oid)?.tree())
                        .transpose()?;
                    let tree = commit.tree()?;
                    (
                        self.image_from_tree(parent.as_ref(), old)?,
                        self.image_from_tree(Some(&tree), new)?,
                    )
                }
            };
            Ok(Some(ImageSides { old, new }))
        })
    }

    fn image_from_index(&self, path: &Path) -> Result<ImageSide> {
        let mut index = self.git().index()?;
        index.read(false)?;
        let Some(item) = index.get_path(path, 0) else {
            return Ok(ImageSide::Absent);
        };
        let mode = i32::try_from(item.mode).unwrap_or_default();
        self.image_from_blob(item.id, mode)
    }

    fn image_from_tree(&self, tree: Option<&Tree<'_>>, path: &Path) -> Result<ImageSide> {
        let Some(tree) = tree else {
            return Ok(ImageSide::Absent);
        };
        let mut current = tree.clone();
        let mut components = path
            .components()
            .filter(|c| matches!(c, std::path::Component::Normal(_)))
            .peekable();
        while let Some(name) = components.next() {
            let Some((id, mode, kind)) = current
                .get_name_bytes(name.as_os_str().as_encoded_bytes())
                .map(|item| (item.id(), item.filemode(), item.kind()))
            else {
                return Ok(ImageSide::Absent);
            };
            if components.peek().is_none() {
                return self.image_from_blob(id, mode);
            }
            if kind != Some(git2::ObjectType::Tree) {
                return Ok(ImageSide::Absent);
            }
            // Distinguish an absent path from an absent object in a treeless clone.
            current = self.git().find_tree(id)?;
        }
        Ok(ImageSide::Absent)
    }

    fn image_from_blob(&self, id: Oid, mode: i32) -> Result<ImageSide> {
        if mode != i32::from(FileMode::Blob) && mode != i32::from(FileMode::BlobExecutable) {
            return Ok(ImageSide::Unreadable);
        }
        // Check the advertised size before copying a blob. This limits the data exported by
        // the preview, not internal work libgit2 may do to resolve a packed object header.
        let (len, kind) = self.git().odb()?.read_header(id)?;
        if kind != git2::ObjectType::Blob {
            return Ok(ImageSide::Unreadable);
        }
        if len as u64 > MAX_IMAGE_BYTES {
            return Ok(ImageSide::TooLarge);
        }
        Ok(ImageSide::Bytes(
            self.git().find_blob(id)?.content().to_vec(),
        ))
    }

    fn image_from_workdir(&self, path: &str) -> ImageSide {
        let Ok(full) = paths::safe_join(self.workdir(), path) else {
            return ImageSide::Unreadable;
        };
        let meta = match std::fs::symlink_metadata(&full) {
            Ok(meta) if meta.is_file() => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return ImageSide::Absent,
            _ => return ImageSide::Unreadable,
        };
        match diff::read_workdir_file(&full, &meta, MAX_IMAGE_BYTES) {
            Ok(Some(bytes)) => ImageSide::Bytes(bytes),
            Ok(None) => ImageSide::TooLarge,
            Err(_) => ImageSide::Unreadable,
        }
    }
}
