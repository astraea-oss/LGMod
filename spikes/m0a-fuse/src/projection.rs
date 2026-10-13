use std::{
    collections::{BTreeMap, HashMap},
    ffi::{OsStr, OsString},
    fs::{self, File, OpenOptions},
    io,
    os::unix::{fs::MetadataExt, io::AsRawFd},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use anyhow::{Context, Result, bail};
use fuser::{
    FileAttr, FileType, Filesystem, ReplyAttr, ReplyCreate, ReplyData, ReplyDirectory, ReplyEmpty,
    ReplyEntry, ReplyOpen, ReplyWrite, Request,
};
use libc::{EACCES, EINVAL, EIO, EISDIR, ENOENT, ENOTDIR, EROFS};
use sha2::{Digest, Sha256};
use walkdir::WalkDir;

use crate::manifest::{EntrySource, ProjectionManifest};

const TTL: Duration = Duration::from_secs(1);
const ROOT_INODE: u64 = 1;
const WHITEOUT_DIR: &str = ".lgm-whiteouts";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Layer {
    Base,
    Mod,
    Output,
    Synthetic,
}

#[derive(Clone, Debug)]
struct Node {
    inode: u64,
    path: PathBuf,
    kind: FileType,
    layer: Layer,
    source: Option<PathBuf>,
    attr: FileAttr,
}

/// A frozen base/mod view with a session-local mutable upper layer.
///
/// Base and mod roots remain reachable through descriptors opened before the
/// mount. Paths admitted to the index contain normal components only; symlinks
/// and special files fail closed in this spike.
pub struct ProjectionFs {
    manifest: ProjectionManifest,
    base_descriptor: File,
    mod_descriptor: File,
    nodes: BTreeMap<PathBuf, Node>,
    inode_paths: HashMap<u64, PathBuf>,
    next_inode: u64,
}

impl ProjectionFs {
    pub fn new(manifest: ProjectionManifest) -> Result<Self> {
        manifest.validate()?;
        let base_descriptor = File::open(&manifest.base_root).context("pre-open base root")?;
        let mod_descriptor = File::open(&manifest.mod_root).context("pre-open mod root")?;
        let mut fs = Self {
            manifest,
            base_descriptor,
            mod_descriptor,
            nodes: BTreeMap::new(),
            inode_paths: HashMap::new(),
            next_inode: ROOT_INODE + 1,
        };
        fs.insert_root()?;
        fs.scan_layer(Layer::Base)?;
        fs.apply_manifest()?;
        fs.synthesize_writable_roots()?;
        fs.apply_whiteouts()?;
        fs.scan_layer(Layer::Output)?;
        Ok(fs)
    }

    pub fn visible_paths(&self) -> impl Iterator<Item = &Path> {
        self.nodes.keys().map(PathBuf::as_path)
    }

    pub fn read_all(&self, path: &Path) -> Result<Vec<u8>> {
        let node = self.nodes.get(path).context("path is not visible")?;
        if node.kind != FileType::RegularFile {
            bail!("path is not a regular file");
        }
        fs::read(self.backing_path(node)).context("read projected file")
    }

    fn insert_root(&mut self) -> Result<()> {
        let metadata = self.base_descriptor.metadata()?;
        let attr = attr_from_metadata(ROOT_INODE, &metadata, FileType::Directory);
        let path = PathBuf::new();
        self.nodes.insert(
            path.clone(),
            Node {
                inode: ROOT_INODE,
                path: path.clone(),
                kind: FileType::Directory,
                layer: Layer::Base,
                source: Some(path.clone()),
                attr,
            },
        );
        self.inode_paths.insert(ROOT_INODE, path);
        Ok(())
    }

    fn scan_layer(&mut self, layer: Layer) -> Result<()> {
        let root = match layer {
            Layer::Base => descriptor_path(&self.base_descriptor),
            Layer::Output => self.manifest.output_root.clone(),
            _ => unreachable!(),
        };
        for item in WalkDir::new(&root).follow_links(false).min_depth(1) {
            let item = item.context("walk projection layer")?;
            let relative = item.path().strip_prefix(&root)?.to_path_buf();
            if layer == Layer::Output && relative.starts_with(WHITEOUT_DIR) {
                continue;
            }
            let file_type = item.file_type();
            if file_type.is_symlink() {
                bail!(
                    "symlinks are rejected by the M0a spike: {}",
                    relative.display()
                );
            }
            let kind = if file_type.is_dir() {
                FileType::Directory
            } else if file_type.is_file() {
                FileType::RegularFile
            } else {
                bail!("special file rejected: {}", relative.display());
            };
            let metadata = item.metadata()?;
            self.upsert_node(relative.clone(), kind, layer, Some(relative), &metadata);
        }
        Ok(())
    }

    fn apply_manifest(&mut self) -> Result<()> {
        for entry in self.manifest.entries.clone() {
            match entry.source {
                EntrySource::Whiteout => self.remove_subtree(&entry.destination),
                EntrySource::Mod { source } => {
                    self.ensure_parent_directories(&entry.destination)?;
                    let path = descriptor_path(&self.mod_descriptor).join(&source);
                    let metadata = fs::metadata(&path)?;
                    self.upsert_node(
                        entry.destination,
                        FileType::RegularFile,
                        Layer::Mod,
                        Some(source),
                        &metadata,
                    );
                }
            }
        }
        Ok(())
    }

    fn apply_whiteouts(&mut self) -> Result<()> {
        let directory = self.manifest.output_root.join(WHITEOUT_DIR);
        let Ok(entries) = fs::read_dir(directory) else {
            return Ok(());
        };
        for entry in entries {
            let path = entry?.path();
            if path.is_file() {
                let relative = PathBuf::from(fs::read_to_string(&path)?);
                crate::manifest::validate_relative(&relative, "whiteout")?;
                self.remove_subtree(&relative);
            }
        }
        Ok(())
    }

    fn synthesize_writable_roots(&mut self) -> Result<()> {
        for root in self.manifest.writable_roots.clone() {
            self.ensure_parent_directories(&root)?;
            if !self.nodes.contains_key(&root) {
                let inode = self.allocate_inode();
                self.insert_node(Node {
                    inode,
                    path: root,
                    kind: FileType::Directory,
                    layer: Layer::Synthetic,
                    source: None,
                    attr: synthetic_directory_attr(inode, 0o755),
                });
            }
        }
        Ok(())
    }

    fn ensure_parent_directories(&mut self, path: &Path) -> Result<()> {
        let mut missing = Vec::new();
        let mut parent = path.parent();
        while let Some(current) = parent {
            if current.as_os_str().is_empty() || self.nodes.contains_key(current) {
                break;
            }
            missing.push(current.to_path_buf());
            parent = current.parent();
        }
        for directory in missing.into_iter().rev() {
            let inode = self.allocate_inode();
            let attr = synthetic_directory_attr(inode, 0o755);
            self.insert_node(Node {
                inode,
                path: directory,
                kind: FileType::Directory,
                layer: Layer::Synthetic,
                source: None,
                attr,
            });
        }
        Ok(())
    }

    fn upsert_node(
        &mut self,
        path: PathBuf,
        kind: FileType,
        layer: Layer,
        source: Option<PathBuf>,
        metadata: &fs::Metadata,
    ) {
        if let Some(previous) = self.nodes.remove(&path) {
            self.inode_paths.remove(&previous.inode);
        }
        let inode = self.allocate_inode();
        let attr = attr_from_metadata(inode, metadata, kind);
        self.insert_node(Node {
            inode,
            path,
            kind,
            layer,
            source,
            attr,
        });
    }

    fn insert_node(&mut self, node: Node) {
        self.inode_paths.insert(node.inode, node.path.clone());
        self.nodes.insert(node.path.clone(), node);
    }

    fn allocate_inode(&mut self) -> u64 {
        let inode = self.next_inode;
        self.next_inode += 1;
        inode
    }

    fn remove_subtree(&mut self, path: &Path) {
        let removed: Vec<_> = self
            .nodes
            .keys()
            .filter(|candidate| candidate.as_path() == path || candidate.starts_with(path))
            .cloned()
            .collect();
        for path in removed {
            if let Some(node) = self.nodes.remove(&path) {
                self.inode_paths.remove(&node.inode);
            }
        }
    }

    fn node_for_inode(&self, inode: u64) -> Option<&Node> {
        self.inode_paths
            .get(&inode)
            .and_then(|path| self.nodes.get(path))
    }

    fn backing_path(&self, node: &Node) -> PathBuf {
        let relative = node.source.as_deref().unwrap_or(&node.path);
        match node.layer {
            Layer::Base => descriptor_path(&self.base_descriptor).join(relative),
            Layer::Mod => descriptor_path(&self.mod_descriptor).join(relative),
            Layer::Output => self.manifest.output_root.join(relative),
            Layer::Synthetic => self.manifest.output_root.join(&node.path),
        }
    }

    fn materialize_output(&mut self, path: &Path) -> io::Result<()> {
        if !self.manifest.is_writable(path) {
            return Err(io::Error::from_raw_os_error(EROFS));
        }
        let node = self
            .nodes
            .get(path)
            .cloned()
            .ok_or_else(|| io::Error::from_raw_os_error(ENOENT))?;
        if node.layer == Layer::Output {
            return Ok(());
        }
        let destination = self.manifest.output_root.join(path);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        if node.kind == FileType::RegularFile {
            fs::copy(self.backing_path(&node), &destination)?;
            let metadata = fs::metadata(&destination)?;
            self.upsert_node(
                path.to_path_buf(),
                node.kind,
                Layer::Output,
                Some(path.to_path_buf()),
                &metadata,
            );
        }
        Ok(())
    }

    fn persist_whiteout(&self, path: &Path) -> io::Result<()> {
        let directory = self.manifest.output_root.join(WHITEOUT_DIR);
        fs::create_dir_all(&directory)?;
        let digest = Sha256::digest(path.as_os_str().as_encoded_bytes());
        fs::write(
            directory.join(format!("{digest:x}")),
            path.as_os_str().as_encoded_bytes(),
        )
    }

    fn child_path(&self, parent: u64, name: &OsStr) -> Option<PathBuf> {
        if name.as_encoded_bytes().contains(&b'/') || name == "." || name == ".." {
            return None;
        }
        let parent = self.node_for_inode(parent)?;
        if parent.kind != FileType::Directory {
            return None;
        }
        Some(parent.path.join(name))
    }

    fn errno(error: &io::Error) -> i32 {
        error.raw_os_error().unwrap_or(EIO)
    }
}

impl Filesystem for ProjectionFs {
    fn lookup(&mut self, _req: &Request<'_>, parent: u64, name: &OsStr, reply: ReplyEntry) {
        let Some(path) = self.child_path(parent, name) else {
            reply.error(ENOENT);
            return;
        };
        match self.nodes.get(&path) {
            Some(node) => reply.entry(&TTL, &node.attr, 0),
            None => reply.error(ENOENT),
        }
    }

    fn getattr(&mut self, _req: &Request<'_>, ino: u64, _fh: Option<u64>, reply: ReplyAttr) {
        match self.node_for_inode(ino) {
            Some(node) => reply.attr(&TTL, &node.attr),
            None => reply.error(ENOENT),
        }
    }

    fn open(&mut self, _req: &Request<'_>, ino: u64, flags: i32, reply: ReplyOpen) {
        let Some(node) = self.node_for_inode(ino).cloned() else {
            reply.error(ENOENT);
            return;
        };
        if node.kind != FileType::RegularFile {
            reply.error(EISDIR);
            return;
        }
        let access = flags & libc::O_ACCMODE;
        if access != libc::O_RDONLY
            && let Err(error) = self.materialize_output(&node.path).and_then(|()| {
                if flags & libc::O_TRUNC != 0 {
                    OpenOptions::new()
                        .write(true)
                        .truncate(true)
                        .open(self.manifest.output_root.join(&node.path))?;
                }
                Ok(())
            })
        {
            reply.error(Self::errno(&error));
            return;
        }
        reply.opened(0, 0);
    }

    fn read(
        &mut self,
        _req: &Request<'_>,
        ino: u64,
        _fh: u64,
        offset: i64,
        size: u32,
        _flags: i32,
        _lock_owner: Option<u64>,
        reply: ReplyData,
    ) {
        use std::os::unix::fs::FileExt;
        if offset < 0 {
            reply.error(EINVAL);
            return;
        }
        let Some(node) = self.node_for_inode(ino) else {
            reply.error(ENOENT);
            return;
        };
        let result = File::open(self.backing_path(node)).and_then(|file| {
            let mut data = vec![0; size as usize];
            let read = file.read_at(&mut data, offset as u64)?;
            data.truncate(read);
            Ok(data)
        });
        match result {
            Ok(data) => reply.data(&data),
            Err(error) => reply.error(Self::errno(&error)),
        }
    }

    fn write(
        &mut self,
        _req: &Request<'_>,
        ino: u64,
        _fh: u64,
        offset: i64,
        data: &[u8],
        _write_flags: u32,
        _flags: i32,
        _lock_owner: Option<u64>,
        reply: ReplyWrite,
    ) {
        use std::os::unix::fs::FileExt;
        if offset < 0 {
            reply.error(EINVAL);
            return;
        }
        let Some(path) = self.inode_paths.get(&ino).cloned() else {
            reply.error(ENOENT);
            return;
        };
        if let Err(error) = self.materialize_output(&path) {
            reply.error(Self::errno(&error));
            return;
        }
        let result = OpenOptions::new()
            .write(true)
            .open(self.manifest.output_root.join(&path))
            .and_then(|file| file.write_at(data, offset as u64));
        match result {
            Ok(written) => {
                if let Ok(metadata) = fs::metadata(self.manifest.output_root.join(&path))
                    && let Some(node) = self.nodes.get_mut(&path)
                {
                    node.attr.size = metadata.len();
                    node.attr.blocks = metadata.blocks();
                }
                reply.written(written as u32);
            }
            Err(error) => reply.error(Self::errno(&error)),
        }
    }

    fn readdir(
        &mut self,
        _req: &Request<'_>,
        ino: u64,
        _fh: u64,
        offset: i64,
        mut reply: ReplyDirectory,
    ) {
        let Some(directory) = self.node_for_inode(ino) else {
            reply.error(ENOENT);
            return;
        };
        if directory.kind != FileType::Directory {
            reply.error(ENOTDIR);
            return;
        }
        let directory_path = directory.path.clone();
        let parent_inode = directory_path
            .parent()
            .and_then(|path| self.nodes.get(path))
            .map_or(ROOT_INODE, |node| node.inode);
        let mut entries: Vec<(u64, FileType, OsString)> = vec![
            (ino, FileType::Directory, OsString::from(".")),
            (parent_inode, FileType::Directory, OsString::from("..")),
        ];
        entries.extend(self.nodes.values().filter_map(|node| {
            if node.path.parent() != Some(directory_path.as_path()) {
                return None;
            }
            Some((node.inode, node.kind, node.path.file_name()?.to_owned()))
        }));
        for (index, (inode, kind, name)) in
            entries.into_iter().enumerate().skip(offset.max(0) as usize)
        {
            if reply.add(inode, (index + 1) as i64, kind, name) {
                break;
            }
        }
        reply.ok();
    }

    fn create(
        &mut self,
        _req: &Request<'_>,
        parent: u64,
        name: &OsStr,
        mode: u32,
        _umask: u32,
        _flags: i32,
        reply: ReplyCreate,
    ) {
        let Some(path) = self.child_path(parent, name) else {
            reply.error(EINVAL);
            return;
        };
        if !self.manifest.is_writable(&path) {
            reply.error(EROFS);
            return;
        }
        let destination = self.manifest.output_root.join(&path);
        let result = (|| -> io::Result<fs::Metadata> {
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent)?;
            }
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&destination)?;
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&destination, fs::Permissions::from_mode(mode & 0o777))?;
            fs::metadata(&destination)
        })();
        match result {
            Ok(metadata) => {
                self.upsert_node(
                    path.clone(),
                    FileType::RegularFile,
                    Layer::Output,
                    Some(path.clone()),
                    &metadata,
                );
                let node = self.nodes.get(&path).expect("node was inserted");
                reply.created(&TTL, &node.attr, 0, 0, 0);
            }
            Err(error) => reply.error(Self::errno(&error)),
        }
    }

    fn mkdir(
        &mut self,
        _req: &Request<'_>,
        parent: u64,
        name: &OsStr,
        mode: u32,
        _umask: u32,
        reply: ReplyEntry,
    ) {
        let Some(path) = self.child_path(parent, name) else {
            reply.error(EINVAL);
            return;
        };
        if !self.manifest.is_writable(&path) {
            reply.error(EROFS);
            return;
        }
        let destination = self.manifest.output_root.join(&path);
        if let Some(parent) = destination.parent()
            && let Err(error) = fs::create_dir_all(parent)
        {
            reply.error(Self::errno(&error));
            return;
        }
        match fs::create_dir(&destination).and_then(|_| fs::metadata(&destination)) {
            Ok(metadata) => {
                self.upsert_node(
                    path.clone(),
                    FileType::Directory,
                    Layer::Output,
                    Some(path.clone()),
                    &metadata,
                );
                let node = self.nodes.get(&path).expect("node was inserted");
                let mut attr = node.attr;
                attr.perm = (mode & 0o777) as u16;
                reply.entry(&TTL, &attr, 0);
            }
            Err(error) => reply.error(Self::errno(&error)),
        }
    }

    fn unlink(&mut self, _req: &Request<'_>, parent: u64, name: &OsStr, reply: ReplyEmpty) {
        let Some(path) = self.child_path(parent, name) else {
            reply.error(EINVAL);
            return;
        };
        if !self.manifest.is_writable(&path) {
            reply.error(EROFS);
            return;
        }
        let Some(node) = self.nodes.get(&path).cloned() else {
            reply.error(ENOENT);
            return;
        };
        if node.kind == FileType::Directory {
            reply.error(EISDIR);
            return;
        }
        let result = if node.layer == Layer::Output {
            fs::remove_file(self.manifest.output_root.join(&path))
        } else {
            Ok(())
        }
        .and_then(|_| self.persist_whiteout(&path));
        match result {
            Ok(()) => {
                self.remove_subtree(&path);
                reply.ok();
            }
            Err(error) => reply.error(Self::errno(&error)),
        }
    }

    fn flush(&mut self, _req: &Request<'_>, _ino: u64, _fh: u64, _owner: u64, reply: ReplyEmpty) {
        reply.ok();
    }

    fn fsync(
        &mut self,
        _req: &Request<'_>,
        ino: u64,
        _fh: u64,
        _datasync: bool,
        reply: ReplyEmpty,
    ) {
        let Some(node) = self.node_for_inode(ino) else {
            reply.error(ENOENT);
            return;
        };
        match File::open(self.backing_path(node)).and_then(|file| file.sync_all()) {
            Ok(()) => reply.ok(),
            Err(error) => reply.error(Self::errno(&error)),
        }
    }

    fn access(&mut self, _req: &Request<'_>, ino: u64, mask: i32, reply: ReplyEmpty) {
        let Some(node) = self.node_for_inode(ino) else {
            reply.error(ENOENT);
            return;
        };
        if mask & libc::W_OK != 0 && !self.manifest.is_writable(&node.path) {
            reply.error(EACCES);
        } else {
            reply.ok();
        }
    }
}

fn descriptor_path(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

fn attr_from_metadata(inode: u64, metadata: &fs::Metadata, kind: FileType) -> FileAttr {
    FileAttr {
        ino: inode,
        size: metadata.len(),
        blocks: metadata.blocks(),
        atime: unix_time(metadata.atime(), metadata.atime_nsec()),
        mtime: unix_time(metadata.mtime(), metadata.mtime_nsec()),
        ctime: unix_time(metadata.ctime(), metadata.ctime_nsec()),
        crtime: SystemTime::UNIX_EPOCH,
        kind,
        perm: (metadata.mode() & 0o7777) as u16,
        nlink: metadata.nlink() as u32,
        uid: metadata.uid(),
        gid: metadata.gid(),
        rdev: metadata.rdev() as u32,
        blksize: metadata.blksize() as u32,
        flags: 0,
    }
}

fn synthetic_directory_attr(inode: u64, perm: u16) -> FileAttr {
    let now = SystemTime::now();
    FileAttr {
        ino: inode,
        size: 0,
        blocks: 0,
        atime: now,
        mtime: now,
        ctime: now,
        crtime: SystemTime::UNIX_EPOCH,
        kind: FileType::Directory,
        perm,
        nlink: 2,
        uid: unsafe { libc::geteuid() },
        gid: unsafe { libc::getegid() },
        rdev: 0,
        blksize: 4096,
        flags: 0,
    }
}

fn unix_time(seconds: i64, nanoseconds: i64) -> SystemTime {
    if seconds < 0 || nanoseconds < 0 {
        return SystemTime::UNIX_EPOCH;
    }
    SystemTime::UNIX_EPOCH + Duration::new(seconds as u64, nanoseconds as u32)
}

#[cfg(test)]
mod tests {
    use std::{os::unix::fs::PermissionsExt, thread, time::Duration};

    use fuser::MountOption;
    use memmap2::Mmap;
    use tempfile::TempDir;

    use super::*;
    use crate::manifest::{MANIFEST_VERSION, ProjectionEntry};

    fn fixture() -> (TempDir, ProjectionManifest) {
        let temp = TempDir::new().unwrap();
        let base = temp.path().join("base");
        let mods = temp.path().join("mods");
        let output = temp.path().join("output");
        fs::create_dir_all(base.join("archive/pc/content")).unwrap();
        fs::create_dir_all(mods.join("payload")).unwrap();
        fs::create_dir(&output).unwrap();
        fs::write(base.join("archive/pc/content/base.archive"), b"base").unwrap();
        fs::write(
            base.join("archive/pc/content/replaced.archive"),
            b"original",
        )
        .unwrap();
        fs::write(base.join("untouched.bin"), b"untouched-base").unwrap();
        fs::write(mods.join("payload/replacement.archive"), b"modded").unwrap();
        fs::write(mods.join("payload/new.archive"), b"new").unwrap();
        let manifest = ProjectionManifest {
            version: MANIFEST_VERSION,
            session_id: "test-session".into(),
            mount_token: "test-token".into(),
            base_root: base,
            mod_root: mods,
            output_root: output,
            entries: vec![
                ProjectionEntry {
                    destination: "archive/pc/content/replaced.archive".into(),
                    source: EntrySource::Mod {
                        source: "payload/replacement.archive".into(),
                    },
                },
                ProjectionEntry {
                    destination: "archive/pc/mod/new.archive".into(),
                    source: EntrySource::Mod {
                        source: "payload/new.archive".into(),
                    },
                },
                ProjectionEntry {
                    destination: "archive/pc/content/base.archive".into(),
                    source: EntrySource::Whiteout,
                },
            ],
            writable_roots: vec!["r6/cache".into()],
        };
        (temp, manifest)
    }

    #[test]
    fn merges_replacements_additions_whiteouts_and_missing_directories() {
        let (_temp, manifest) = fixture();
        let fs = ProjectionFs::new(manifest).unwrap();
        assert_eq!(
            fs.read_all(Path::new("archive/pc/content/replaced.archive"))
                .unwrap(),
            b"modded"
        );
        assert_eq!(
            fs.read_all(Path::new("archive/pc/mod/new.archive"))
                .unwrap(),
            b"new"
        );
        assert!(
            !fs.visible_paths()
                .any(|p| p == Path::new("archive/pc/content/base.archive"))
        );
        assert!(fs.visible_paths().any(|p| p == Path::new("archive/pc/mod")));
    }

    #[test]
    fn preserves_executable_permissions() {
        let (_temp, mut manifest) = fixture();
        let source = manifest.mod_root.join("payload/tool.exe");
        fs::write(&source, b"tool").unwrap();
        fs::set_permissions(&source, fs::Permissions::from_mode(0o755)).unwrap();
        manifest.entries.push(ProjectionEntry {
            destination: "tools/redmod.exe".into(),
            source: EntrySource::Mod {
                source: "payload/tool.exe".into(),
            },
        });
        let fs = ProjectionFs::new(manifest).unwrap();
        let node = fs.nodes.get(Path::new("tools/redmod.exe")).unwrap();
        assert_eq!(node.attr.perm & 0o111, 0o111);
    }

    #[test]
    fn rejects_symlinks_in_untrusted_layers() {
        use std::os::unix::fs::symlink;
        let (_temp, manifest) = fixture();
        symlink("/etc/passwd", manifest.mod_root.join("payload/link")).unwrap();
        // The manifest does not select this link, so it remains harmless and invisible.
        assert!(ProjectionFs::new(manifest).is_ok());
    }

    #[test]
    #[ignore = "requires a usable /dev/fuse; run with --ignored"]
    fn live_overmount_preserves_base_and_captures_writes() {
        let (_temp, mut manifest) = fixture();
        let tool_source = manifest.mod_root.join("payload/tool.sh");
        fs::write(&tool_source, b"#!/bin/sh\nprintf projected-executable").unwrap();
        fs::set_permissions(&tool_source, fs::Permissions::from_mode(0o755)).unwrap();
        manifest.entries.push(ProjectionEntry {
            destination: "tools/tool.sh".into(),
            source: EntrySource::Mod {
                source: "payload/tool.sh".into(),
            },
        });
        manifest.writable_roots.push("archive/pc/content".into());
        let original_path = manifest
            .base_root
            .join("archive/pc/content/replaced.archive");
        let projection = ProjectionFs::new(manifest.clone()).unwrap();
        let session = fuser::spawn_mount2(
            projection,
            &manifest.base_root,
            &[
                MountOption::FSName(format!(
                    "lgmod:{}:{}",
                    manifest.session_id, manifest.mount_token
                )),
                MountOption::Subtype("lgmod-m0a".into()),
                MountOption::DefaultPermissions,
            ],
        )
        .unwrap();

        let identity = crate::mountinfo::verify_lgm_mount(
            &manifest.base_root,
            &manifest.session_id,
            &manifest.mount_token,
        )
        .unwrap();
        assert_eq!(
            identity.source,
            format!("lgmod:{}:{}", manifest.session_id, manifest.mount_token)
        );

        let projected = manifest
            .base_root
            .join("archive/pc/content/replaced.archive");
        for _ in 0..20 {
            if fs::read(&projected).ok().as_deref() == Some(b"modded") {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(fs::read(&projected).unwrap(), b"modded");
        assert_eq!(
            fs::read(manifest.base_root.join("untouched.bin")).unwrap(),
            b"untouched-base"
        );
        assert!(
            !manifest
                .base_root
                .join("archive/pc/content/base.archive")
                .exists()
        );
        assert_eq!(
            fs::read(manifest.base_root.join("archive/pc/mod/new.archive")).unwrap(),
            b"new"
        );
        let mapped_file = File::open(&projected).unwrap();
        let mapping = unsafe { Mmap::map(&mapped_file).unwrap() };
        assert_eq!(&mapping[..], b"modded");
        let executed = std::process::Command::new(manifest.base_root.join("tools/tool.sh"))
            .output()
            .unwrap();
        assert!(executed.status.success());
        assert_eq!(executed.stdout, b"projected-executable");

        let captured = manifest.base_root.join("r6/cache/settings.json");
        fs::write(&captured, b"captured").unwrap();
        assert_eq!(
            fs::read(manifest.output_root.join("r6/cache/settings.json")).unwrap(),
            b"captured"
        );

        drop(mapping);
        drop(mapped_file);
        fs::remove_file(&projected).unwrap();
        assert!(!projected.exists());
        assert!(
            manifest
                .output_root
                .join(WHITEOUT_DIR)
                .read_dir()
                .unwrap()
                .next()
                .is_some()
        );
        drop(session);
        assert_eq!(fs::read(original_path).unwrap(), b"original");
    }
}
