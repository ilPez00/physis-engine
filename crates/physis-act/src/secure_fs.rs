//! Descriptor-relative filesystem operations for the action engine.

use std::cell::RefCell;
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::Context;
use rustix::fs::{
    fchmod, flock, mkdirat, openat, renameat, renameat_with, statat, unlinkat, AtFlags, Dir,
    FileType, FlockOperation, Mode, OFlags, RenameFlags,
};
use rustix::io::Errno;
use sha2::{Digest, Sha256};

const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const FILE_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub(super) struct RootFd {
    fd: File,
    identity: String,
    created_parents: RefCell<Vec<crate::CreatedParent>>,
}

pub(super) struct Inspected {
    pub kind: &'static str,
    pub bytes: Option<u64>,
    pub fingerprint: String,
    pub mode: u32,
}

/// Atomic no-replace rename with an honest refusal when the filesystem
/// cannot do it. `renameat2(RENAME_NOREPLACE)` returns EINVAL on FUSE
/// (and some network filesystems). We fail closed with a stated reason
/// instead of silently downgrading to a non-atomic rename: the
/// no-replace guarantee is load-bearing for act reversibility.
fn rename_noreplace(
    from_dir: &File,
    from_name: &CStr,
    to_dir: &File,
    to_name: &CStr,
    what: &str,
) -> anyhow::Result<()> {
    renameat_with(from_dir, from_name, to_dir, to_name, RenameFlags::NOREPLACE).map_err(|error| {
        if error == Errno::INVAL {
            anyhow::anyhow!(
                "atomic no-replace rename unsupported on this filesystem (EINVAL, typical of FUSE); {what} refused rather than executed non-atomically"
            )
        } else {
            error.into()
        }
    })
}

impl RootFd {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let fd =
            File::open(path).with_context(|| format!("open workspace root {}", path.display()))?;
        let metadata = fd.metadata()?;
        if !metadata.is_dir() {
            anyhow::bail!("workspace root is not a directory: {}", path.display());
        }
        let identity = format!("{}:{}", metadata.dev(), metadata.ino());
        Ok(Self {
            fd,
            identity,
            created_parents: RefCell::new(Vec::new()),
        })
    }

    pub fn identity(&self) -> &str {
        &self.identity
    }

    pub fn created_parents(&self) -> Vec<crate::CreatedParent> {
        self.created_parents.borrow().clone()
    }

    pub fn cleanup_created_parents(&self, parents: &[crate::CreatedParent]) -> Vec<String> {
        let mut retained = Vec::new();
        for parent in parents.iter().rev() {
            if let Err(error) = self.cleanup_parent(parent) {
                retained.push(format!("{}: {error}", parent.path));
            }
        }
        retained
    }

    fn cleanup_parent(&self, expected: &crate::CreatedParent) -> anyhow::Result<()> {
        // shortcut: same-user mutation between stat and unlink is not isolated;
        // require an OS sandbox before accepting hostile concurrent writers.
        crate::validate_user_path(&expected.path)?;
        if !self.check_parent(&expected.path, expected)? {
            return Ok(());
        }
        if expected.mode & 0o300 != 0o300 {
            // Moving a directory between parents requires write access to it.
            // unlinkat needs only its parent and still refuses nonempty content.
            let (parent, name) = self.parent(&expected.path, false)?;
            unlinkat(&parent, &name, AtFlags::REMOVEDIR)?;
            return Ok(());
        }
        let captured = loop {
            let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let path = format!(".physis-act/stash/parent-{}-{sequence}", std::process::id());
            if self.inspect(&path)?.is_none() {
                break path;
            }
        };
        self.rename(&expected.path, &captured)?;
        let removal = (|| -> anyhow::Result<()> {
            if !self.check_parent(&captured, expected)? {
                anyhow::bail!("captured parent disappeared");
            }
            // Nonrecursive removal refuses any newly added child.
            let (parent, name) = self.parent(&captured, false)?;
            unlinkat(&parent, &name, AtFlags::REMOVEDIR)?;
            Ok(())
        })();
        if let Err(error) = removal {
            if let Err(recovery) = self.rename(&captured, &expected.path) {
                anyhow::bail!("cleanup failed: {error}; content retained at {captured}; recovery failed: {recovery}");
            }
            anyhow::bail!("parent preserved: {error}");
        }
        Ok(())
    }

    pub fn check_parent(&self, rel: &str, expected: &crate::CreatedParent) -> anyhow::Result<bool> {
        let (parent, name) = self.parent(rel, false)?;
        let actual = match statat(&parent, &name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => parent_record(rel, &stat),
            Err(Errno::NOENT) => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        if actual.device != expected.device
            || actual.inode != expected.inode
            || actual.mode != expected.mode
            || FileType::from_raw_mode(actual.mode) != FileType::Directory
        {
            anyhow::bail!("created parent changed: {}; preserved", expected.path);
        }
        Ok(true)
    }

    pub fn inspect(&self, rel: &str) -> anyhow::Result<Option<Inspected>> {
        let (parent, name) = match self.parent(rel, false) {
            Ok(parent) => parent,
            Err(error) if is_noent(&error) => return Ok(None),
            Err(error) => return Err(error),
        };
        self.inspect_at(&parent, &name)
    }

    pub fn fingerprint(&self, rel: &str) -> anyhow::Result<Option<String>> {
        Ok(self.inspect(rel)?.map(|entry| entry.fingerprint))
    }

    pub fn ensure_state(&self) -> anyhow::Result<()> {
        let state = self.ensure_dir(".physis-act", 0o700)?;
        fchmod(&state, Mode::from(0o700))?;
        self.ensure_dir(".physis-act/stash", 0o700)?;
        match self.inspect(".physis-act/transactions.jsonl")? {
            Some(entry) if entry.kind == "file" => {}
            Some(_) => anyhow::bail!("invalid Physis action history file"),
            None => {}
        }
        Ok(())
    }

    pub fn mkdir_path(&self, rel: &str, create_parents: bool) -> anyhow::Result<()> {
        let (parent, name) = self.parent(rel, create_parents)?;
        mkdirat(&parent, &name, Mode::from(0o755))
            .map_err(anyhow::Error::from)
            .with_context(|| format!("create directory {rel}"))
    }

    fn ensure_dir(&self, rel: &str, mode: u32) -> anyhow::Result<File> {
        let (parent, name) = self.parent(rel, true)?;
        match mkdirat(&parent, &name, Mode::from(mode)) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
        let fd = openat(&parent, &name, DIR_FLAGS, Mode::empty())?;
        Ok(File::from(fd))
    }

    pub fn write_new(
        &self,
        rel: &str,
        content: &[u8],
        existing_mode: Option<u32>,
    ) -> anyhow::Result<()> {
        let (parent, name) = self.parent(rel, true)?;
        Self::write_new_at(&parent, &name, content, existing_mode)
    }

    pub fn write_new_at(
        parent: &File,
        name: &CStr,
        content: &[u8],
        existing_mode: Option<u32>,
    ) -> anyhow::Result<()> {
        let temp_mode = if existing_mode.is_some() {
            0o600
        } else {
            0o666
        };
        let (temp_name, mut file) = create_temp_file(parent, Mode::from(temp_mode))?;
        let result = (|| {
            file.write_all(content)?;
            if let Some(mode) = existing_mode {
                fchmod(&file, Mode::from(mode & 0o777))?;
            }
            rename_noreplace(parent, &temp_name, parent, name, "write")?;
            Ok(())
        })();
        if result.is_err() {
            drop(file);
            let _ = unlinkat(parent, &temp_name, AtFlags::empty());
        }
        result
    }

    pub fn read_file(&self, rel: &str) -> anyhow::Result<Option<String>> {
        let (parent, name) = match self.parent(rel, false) {
            Ok(parent) => parent,
            Err(error) if is_noent(&error) => return Ok(None),
            Err(error) => return Err(error),
        };
        let fd = match openat(&parent, &name, FILE_FLAGS, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let mut file = File::from(fd);
        if !file.metadata()?.is_file() {
            anyhow::bail!("expected regular file: {rel}");
        }
        let mut text = String::new();
        file.read_to_string(&mut text)?;
        Ok(Some(text))
    }

    /// Append `bytes` to `rel`, creating it (and its parents) when absent.
    ///
    /// `existing_mode` preserves the file's permissions across the
    /// replace-by-rename; `None` means the old `0600` default, which is what
    /// the action history wants and what every append did before this
    /// parameter existed.
    pub fn append_file(
        &self,
        rel: &str,
        bytes: &[u8],
        existing_mode: Option<u32>,
    ) -> anyhow::Result<()> {
        let (parent, name) = self.parent(rel, true)?;
        // Serialize writers while replacing the log entry with a fresh inode.
        // In-place append would mutate any outside hard-link alias to the log.
        flock(&parent, FlockOperation::LockExclusive)?;
        let mut existing = match openat(&parent, &name, FILE_FLAGS, Mode::empty()) {
            Ok(fd) => {
                let file = File::from(fd);
                if !file.metadata()?.is_file() {
                    anyhow::bail!("action history is not a regular file");
                }
                Some(file)
            }
            Err(Errno::NOENT) => None,
            Err(error) => return Err(error.into()),
        };

        let (temp_name, mut temp_file) = create_temp_file(&parent, Mode::from(0o600))?;

        let result = (|| {
            if let Some(existing) = existing.as_mut() {
                std::io::copy(existing, &mut temp_file)?;
            }
            temp_file.write_all(bytes)?;
            fchmod(&temp_file, Mode::from(existing_mode.unwrap_or(0o600)))?;
            drop(temp_file);
            renameat(&parent, &temp_name, &parent, &name)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = unlinkat(&parent, &temp_name, AtFlags::empty());
        }
        result
    }

    pub fn rename(&self, from: &str, to: &str) -> anyhow::Result<()> {
        let (from_parent, from_name) = self.parent(from, false)?;
        let (to_parent, to_name) = self.parent(to, true)?;
        rename_noreplace(
            &from_parent,
            &from_name,
            &to_parent,
            &to_name,
            &format!("move {from} to {to}"),
        )
        .with_context(|| format!("move {from} to {to}"))
    }

    pub fn copy(&self, from: &str, to: &str, expected: &str) -> anyhow::Result<()> {
        let (source_parent, source_name) = self.parent(from, false)?;
        let source = self.open_entry(&source_parent, &source_name)?;
        if fingerprint_fd(&source)? != expected {
            anyhow::bail!("refused: world changed after preview");
        }
        let (target_parent, target_name) = self.parent(to, true)?;
        let metadata = source.metadata()?;
        if metadata.is_file() {
            copy_file_at(&source, &target_parent, &target_name, Some(expected))?;
        } else if metadata.is_dir() {
            let (temp_name, target) = create_temp_directory(&target_parent)?;
            let result: anyhow::Result<()> = (|| {
                copy_directory(&source, &target)?;
                fchmod(&target, permissions(&metadata))?;
                if fingerprint_fd(&target)? != expected {
                    anyhow::bail!("refused: copied content differs from preview");
                }
                rename_noreplace(
                    &target_parent,
                    &temp_name,
                    &target_parent,
                    &target_name,
                    "copy",
                )?;
                Ok(())
            })();
            if result.is_err() {
                drop(target);
                let _ = remove_at(&target_parent, &temp_name, true);
            }
            result?;
        } else {
            anyhow::bail!("copy refuses unsupported filesystem object: {from}");
        }
        Ok(())
    }

    pub fn remove(&self, rel: &str, recursive: bool) -> anyhow::Result<()> {
        let (parent, name) = self.parent(rel, false)?;
        remove_at(&parent, &name, recursive)
    }

    fn parent(&self, rel: &str, create: bool) -> anyhow::Result<(File, CString)> {
        let mut parts = path_parts(rel)?;
        let name = parts
            .pop()
            .ok_or_else(|| anyhow::anyhow!("workspace root is not an operation target"))?;
        let mut dir = self.fd.try_clone()?;
        let mut prefix = PathBuf::new();
        for part in parts {
            prefix.push(std::ffi::OsStr::from_bytes(part.as_bytes()));
            match openat(&dir, &part, DIR_FLAGS, Mode::empty()) {
                Ok(fd) => dir = File::from(fd),
                Err(Errno::NOENT) if create => {
                    let created = match mkdirat(&dir, &part, Mode::from(0o755)) {
                        Ok(()) => true,
                        Err(Errno::EXIST) => false,
                        Err(error) => return Err(error.into()),
                    };
                    // Housekeeping directories are not user-action effects.
                    if created && !prefix.starts_with(".physis-act") {
                        let stat =
                            statat(&dir, &part, AtFlags::SYMLINK_NOFOLLOW).with_context(|| {
                                format!(
                                    "PARTIAL: created parent {} identity unavailable",
                                    prefix.display()
                                )
                            })?;
                        self.created_parents
                            .borrow_mut()
                            .push(parent_record(&prefix.to_string_lossy(), &stat));
                    }
                    let fd = openat(&dir, &part, DIR_FLAGS, Mode::empty())?;
                    dir = File::from(fd);
                }
                Err(error) => return Err(error.into()),
            }
        }
        Ok((dir, name))
    }

    fn inspect_at(&self, parent: &File, name: &CStr) -> anyhow::Result<Option<Inspected>> {
        let stat = match statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(Errno::NOENT) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        match FileType::from_raw_mode(stat.st_mode) {
            FileType::RegularFile | FileType::Directory => {}
            FileType::Symlink => anyhow::bail!("symlinks are refused: {}", name.to_string_lossy()),
            _ => anyhow::bail!("unsupported filesystem object: {}", name.to_string_lossy()),
        }
        let entry = self.open_entry(parent, name)?;
        let metadata = entry.metadata()?;
        let (kind, bytes) = if metadata.is_dir() {
            ("dir", None)
        } else if metadata.is_file() {
            ("file", Some(metadata.len()))
        } else {
            anyhow::bail!("unsupported filesystem object: {}", name.to_string_lossy());
        };
        let fingerprint = fingerprint_fd(&entry)?;
        Ok(Some(Inspected {
            kind,
            bytes,
            fingerprint,
            mode: metadata.mode(),
        }))
    }

    fn open_entry(&self, parent: &File, name: &CStr) -> anyhow::Result<File> {
        let fd = openat(parent, name, FILE_FLAGS, Mode::empty())?;
        Ok(File::from(fd))
    }
}

// Device/inode widths differ across supported Unix platforms.
#[allow(clippy::unnecessary_cast)]
fn parent_record(path: &str, stat: &rustix::fs::Stat) -> crate::CreatedParent {
    crate::CreatedParent {
        path: path.into(),
        device: stat.st_dev as u64,
        inode: stat.st_ino as u64,
        mode: stat.st_mode as u32,
    }
}

fn path_parts(rel: &str) -> anyhow::Result<Vec<CString>> {
    let mut parts = Vec::new();
    for component in Path::new(rel).components() {
        match component {
            Component::Normal(part) => parts.push(CString::new(part.as_bytes())?),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                anyhow::bail!("unsafe path is refused: {rel}");
            }
        }
    }
    Ok(parts)
}

fn is_noent(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Errno>() == Some(&Errno::NOENT)
}

fn copy_file_at(
    source: &File,
    parent: &File,
    name: &CStr,
    expected: Option<&str>,
) -> anyhow::Result<()> {
    let metadata = source.metadata()?;
    if !metadata.is_file() {
        anyhow::bail!("copy refuses unsupported filesystem object");
    }
    let (temp_name, mut target) = create_temp_file(parent, Mode::from(0o600))?;
    let mut source = source.try_clone()?;
    let result = (|| {
        std::io::copy(&mut source, &mut target)?;
        fchmod(&target, permissions(&metadata))?;
        if let Some(expected) = expected {
            let copied = File::from(openat(parent, &temp_name, FILE_FLAGS, Mode::empty())?);
            if fingerprint_fd(&copied)? != expected {
                anyhow::bail!("refused: copied content differs from preview");
            }
        }
        renameat_with(parent, &temp_name, parent, name, RenameFlags::NOREPLACE)?;
        Ok(())
    })();
    if result.is_err() {
        drop(target);
        let _ = unlinkat(parent, &temp_name, AtFlags::empty());
    }
    result
}

fn create_temp_file(parent: &File, mode: Mode) -> anyhow::Result<(CString, File)> {
    loop {
        let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let name = CString::new(format!(".physis-act-tmp-{}-{sequence}", std::process::id()))?;
        match openat(
            parent,
            &name,
            OFlags::WRONLY
                .union(OFlags::CREATE)
                .union(OFlags::EXCL)
                .union(OFlags::NOFOLLOW)
                .union(OFlags::CLOEXEC),
            mode,
        ) {
            Ok(fd) => return Ok((name, File::from(fd))),
            Err(Errno::EXIST) => continue,
            Err(error) => return Err(error.into()),
        }
    }
}

fn create_temp_directory(parent: &File) -> anyhow::Result<(CString, File)> {
    loop {
        let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let name = CString::new(format!(".physis-act-tmp-{}-{sequence}", std::process::id()))?;
        match mkdirat(parent, &name, Mode::from(0o700)) {
            Ok(()) => match openat(parent, &name, DIR_FLAGS, Mode::empty()) {
                Ok(fd) => return Ok((name, File::from(fd))),
                Err(error) => {
                    let _ = unlinkat(parent, &name, AtFlags::REMOVEDIR);
                    return Err(error.into());
                }
            },
            Err(Errno::EXIST) => continue,
            Err(error) => return Err(error.into()),
        }
    }
}

fn copy_directory(source: &File, target: &File) -> anyhow::Result<()> {
    for name in names(source)? {
        let source_fd = openat(source, &name, FILE_FLAGS, Mode::empty())?;
        let source_entry = File::from(source_fd);
        let metadata = source_entry.metadata()?;
        if metadata.is_file() {
            copy_file_at(&source_entry, target, &name, None)?;
        } else if metadata.is_dir() {
            mkdirat(target, &name, Mode::from(0o700))?;
            let target_fd = openat(target, &name, DIR_FLAGS, Mode::empty())?;
            let target_entry = File::from(target_fd);
            copy_directory(&source_entry, &target_entry)?;
            fchmod(&target_entry, permissions(&metadata))?;
        } else {
            anyhow::bail!(
                "copy refuses unsupported filesystem object: {}",
                name.to_string_lossy()
            );
        }
    }
    Ok(())
}

fn remove_at(parent: &File, name: &CStr, recursive: bool) -> anyhow::Result<()> {
    let stat = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
    match FileType::from_raw_mode(stat.st_mode) {
        FileType::RegularFile => unlinkat(parent, name, AtFlags::empty())?,
        FileType::Directory => {
            let fd = openat(parent, name, DIR_FLAGS, Mode::empty())?;
            let directory = File::from(fd);
            if recursive {
                for child in names(&directory)? {
                    remove_at(&directory, &child, true)?;
                }
            }
            unlinkat(parent, name, AtFlags::REMOVEDIR)?;
        }
        FileType::Symlink => anyhow::bail!("symlinks are refused: {}", name.to_string_lossy()),
        _ => anyhow::bail!("unsupported filesystem object: {}", name.to_string_lossy()),
    }
    Ok(())
}

fn names(directory: &File) -> anyhow::Result<Vec<CString>> {
    let mut entries = Dir::read_from(directory)?;
    let mut names = Vec::new();
    for entry in &mut entries {
        let name = entry?.file_name().to_owned();
        if name.as_bytes() != b"." && name.as_bytes() != b".." {
            names.push(name);
        }
    }
    names.sort_by(|left, right| left.as_bytes().cmp(right.as_bytes()));
    Ok(names)
}

fn fingerprint_fd(file: &File) -> anyhow::Result<String> {
    let metadata = file.metadata()?;
    if !metadata.is_file() && !metadata.is_dir() {
        anyhow::bail!("unsupported filesystem object");
    }
    let mut digest = Sha256::new();
    if metadata.is_file() {
        digest.update(b"file\0");
        hash_mode(&mut digest, &metadata);
        digest.update(metadata.len().to_be_bytes());
        hash_file(&mut digest, file)?;
    } else {
        digest.update(b"dir\0");
        hash_mode(&mut digest, &metadata);
        hash_directory(&mut digest, file)?;
    }
    Ok(format!("{:x}", digest.finalize()))
}

fn hash_directory(digest: &mut Sha256, directory: &File) -> anyhow::Result<()> {
    for name in names(directory)? {
        let fd = openat(directory, &name, FILE_FLAGS, Mode::empty())?;
        let file = File::from(fd);
        let metadata = file.metadata()?;
        if metadata.is_dir() {
            digest.update(b"d\0");
            hash_name(digest, &name);
            hash_mode(digest, &metadata);
            hash_directory(digest, &file)?;
        } else if metadata.is_file() {
            digest.update(b"f\0");
            hash_name(digest, &name);
            hash_mode(digest, &metadata);
            digest.update(metadata.len().to_be_bytes());
            hash_file(digest, &file)?;
        } else {
            anyhow::bail!("unsupported filesystem object: {}", name.to_string_lossy());
        }
    }
    Ok(())
}

fn hash_file(digest: &mut Sha256, file: &File) -> anyhow::Result<()> {
    let mut offset = 0;
    let mut buffer = [0; 8192];
    loop {
        let read = file.read_at(&mut buffer, offset)?;
        if read == 0 {
            return Ok(());
        }
        digest.update(&buffer[..read]);
        offset += read as u64;
    }
}

fn hash_name(digest: &mut Sha256, name: &CString) {
    digest.update(name.as_bytes());
    digest.update(b"\0");
}

fn hash_mode(digest: &mut Sha256, metadata: &std::fs::Metadata) {
    digest.update(metadata.mode().to_be_bytes());
}

fn permissions(metadata: &std::fs::Metadata) -> Mode {
    Mode::from_raw_mode((metadata.mode() & 0o7777) as _)
}
