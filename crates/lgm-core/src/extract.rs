//! Bounded extraction of downloaded archives into a new private directory.
//!
//! `Tree` holds the rules that do not depend on the archive format: relative
//! paths only, no file ever written through a link, and limits on entries and
//! real unpacked bytes. `tar_gz` feeds it a `.tar.gz`; another format only has
//! to feed it entries.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt, symlink},
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Files, directories and links together.
    pub entries: usize,
    pub file_bytes: u64,
    pub total_bytes: u64,
}

/// A directory being filled from an untrusted archive. Dropping it without
/// `finish` removes everything it wrote.
pub struct Tree {
    root: PathBuf,
    limits: Limits,
    entries: usize,
    bytes: u64,
    links: Vec<(PathBuf, PathBuf)>,
    finished: bool,
}

impl Tree {
    /// `root` must not exist yet; its parent must.
    pub fn create(root: &Path, limits: Limits) -> Result<Self> {
        fs::DirBuilder::new()
            .mode(0o700)
            .create(root)
            .with_context(|| format!("create {}", root.display()))?;
        Ok(Self {
            root: root.canonicalize()?,
            limits,
            entries: 0,
            bytes: 0,
            links: Vec::new(),
            finished: false,
        })
    }

    fn count_entry(&mut self) -> Result<()> {
        self.entries += 1;
        ensure!(
            self.entries <= self.limits.entries,
            "Archive has more than {} entries",
            self.limits.entries
        );
        Ok(())
    }

    /// No link exists until `finish`, so creating parents cannot leave the root.
    fn place(&self, path: &Path) -> Result<PathBuf> {
        let relative = relative(path)?;
        ensure!(
            !relative.as_os_str().is_empty(),
            "Archive entry has no name"
        );
        let target = self.root.join(relative);
        create_directories(target.parent().unwrap())?;
        Ok(target)
    }

    pub fn directory(&mut self, path: &Path) -> Result<()> {
        self.count_entry()?;
        let relative = relative(path)?;
        create_directories(&self.root.join(relative))
    }

    /// `check` runs regularly while the file is written, so a long extraction
    /// can be cancelled.
    pub fn file(
        &mut self,
        path: &Path,
        executable: bool,
        reader: &mut impl Read,
        check: &mut dyn FnMut() -> Result<()>,
    ) -> Result<()> {
        self.count_entry()?;
        let target = self.place(path)?;
        let mode = if executable { 0o755 } else { 0o644 };
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&target)
            .with_context(|| format!("Cannot extract {}", path.display()))?;
        let mut written = 0u64;
        let mut buffer = vec![0u8; 128 * 1024];
        loop {
            check()?;
            let count = match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => {
                    return Err(error).with_context(|| format!("Cannot read {}", path.display()));
                }
            };
            written += count as u64;
            self.bytes += count as u64;
            ensure!(
                written <= self.limits.file_bytes && self.bytes <= self.limits.total_bytes,
                "Archive unpacks to more than the allowed size"
            );
            file.write_all(&buffer[..count])?;
        }
        // The umask must not decide whether a runtime is executable.
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        Ok(())
    }

    /// The link is only created by `finish`, once every file is in place.
    pub fn link(&mut self, path: &Path, target: &Path) -> Result<()> {
        self.count_entry()?;
        ensure!(
            !target.as_os_str().is_empty() && !target.is_absolute(),
            "Archive link {} is not relative",
            path.display()
        );
        let path = self.place(path)?;
        self.links.push((path, target.to_owned()));
        Ok(())
    }

    /// Creates the links and keeps the tree. Every link must lead to something
    /// inside it.
    pub fn finish(mut self) -> Result<()> {
        for (path, target) in &self.links {
            symlink(target, path).with_context(|| format!("Cannot link {}", path.display()))?;
        }
        // Checked on disk, because links can lead through other links.
        for (path, _) in &self.links {
            let resolved = path
                .canonicalize()
                .with_context(|| format!("Archive link {} leads nowhere", path.display()))?;
            ensure!(
                resolved.starts_with(&self.root),
                "Archive link {} leads outside the archive",
                path.display()
            );
        }
        self.finished = true;
        Ok(())
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        if !self.finished {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
}

fn create_directories(path: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(path)
        .with_context(|| format!("create {}", path.display()))
}

fn relative(path: &Path) -> Result<PathBuf> {
    ensure!(
        path.as_os_str().len() <= 4096 && path.components().count() <= 64,
        "Archive path is too long"
    );
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => result.push(part),
            Component::CurDir => {}
            _ => bail!("Archive path {} leaves the archive", path.display()),
        }
    }
    Ok(result)
}

/// Extracts a `.tar.gz` whose entries all sit in one top-level directory, which
/// is not part of the result. Only files, directories and links are accepted.
pub fn tar_gz(
    archive: &Path,
    root: &Path,
    limits: Limits,
    check: &mut dyn FnMut() -> Result<()>,
) -> Result<()> {
    let file = File::open(archive).with_context(|| format!("open {}", archive.display()))?;
    let mut tree = Tree::create(root, limits)?;
    // Headers and padding are not counted as unpacked bytes, so the stream has
    // its own ceiling: up to 4 KiB of overhead for each entry.
    let ceiling = limits
        .total_bytes
        .saturating_add(limits.entries as u64 * 4096);
    let stream = flate2::read::GzDecoder::new(io::BufReader::new(file)).take(ceiling);
    let mut archive = tar::Archive::new(stream);
    let mut top = None::<PathBuf>;
    for entry in archive.entries()? {
        check()?;
        let mut entry = entry.context("Archive is damaged")?;
        let kind = entry.header().entry_type();
        if kind == tar::EntryType::XGlobalHeader {
            tree.count_entry()?;
            continue;
        }
        let full = relative(&entry.path()?)?;
        let mut parts = full.components();
        let Some(first) = parts.next() else {
            tree.count_entry()?;
            continue;
        };
        let first = PathBuf::from(first.as_os_str());
        let path = parts.as_path().to_owned();
        ensure!(
            *top.get_or_insert_with(|| first.clone()) == first,
            "Archive has more than one top-level directory"
        );
        if path.as_os_str().is_empty() && !kind.is_dir() {
            bail!("Archive has no top-level directory");
        }
        match kind {
            tar::EntryType::Directory => tree.directory(&path)?,
            tar::EntryType::Regular => {
                let size = entry.size();
                ensure!(
                    size <= limits.file_bytes,
                    "Archive unpacks to more than the allowed size"
                );
                let executable = entry.header().mode()? & 0o111 != 0;
                let before = tree.bytes;
                tree.file(&path, executable, &mut entry, check)?;
                ensure!(tree.bytes - before == size, "Archive is truncated");
            }
            tar::EntryType::Symlink => {
                let target = entry
                    .link_name()?
                    .context("Archive link has no target")?
                    .into_owned();
                tree.link(&path, &target)?;
            }
            _ => bail!("Archive entry {} has an unsupported type", full.display()),
        }
    }
    ensure!(top.is_some(), "Archive is empty");
    tree.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};

    const LIMITS: Limits = Limits {
        entries: 20,
        file_bytes: 1000,
        total_bytes: 1500,
    };

    enum Item<'a> {
        File(&'a str, u32, &'a [u8]),
        Special(&'a str, tar::EntryType, &'a str),
    }
    use Item::{File, Special};

    fn header(name: &str, kind: tar::EntryType, mode: u32, size: u64, link: &str) -> tar::Header {
        let mut header = tar::Header::new_gnu();
        // Written raw: the builder itself refuses hostile names.
        header.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
        header.as_mut_bytes()[157..157 + link.len()].copy_from_slice(link.as_bytes());
        header.set_entry_type(kind);
        header.set_mode(mode);
        header.set_size(size);
        header.set_cksum();
        header
    }

    fn unpack(items: &[Item]) -> (tempfile::TempDir, Result<()>) {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("a.tar.gz");
        let mut builder = tar::Builder::new(GzEncoder::new(
            fs::File::create(&path).unwrap(),
            Compression::fast(),
        ));
        for item in items {
            match item {
                File(name, mode, bytes) => builder.append(
                    &header(name, tar::EntryType::Regular, *mode, bytes.len() as u64, ""),
                    *bytes,
                ),
                Special(name, kind, link) => {
                    builder.append(&header(name, *kind, 0o777, 0, link), io::empty())
                }
            }
            .unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap();
        let result = tar_gz(&path, &temp.path().join("out"), LIMITS, &mut || Ok(()));
        (temp, result)
    }

    const LINK: tar::EntryType = tar::EntryType::Symlink;
    const DIR: tar::EntryType = tar::EntryType::Directory;

    #[test]
    fn a_runtime_layout_is_unpacked_without_its_top_directory() {
        let (temp, result) = unpack(&[
            Special("jdk-21-jre/", DIR, ""),
            // Links may precede the file they lead to.
            Special("jdk-21-jre/legal/a/LICENSE", LINK, "../base/LICENSE"),
            File("jdk-21-jre/bin/java", 0o4755, b"java"),
            File("jdk-21-jre/legal/base/LICENSE", 0o444, b"text"),
            Special("jdk-21-jre/man/ja", LINK, "ja_JP"),
            File("jdk-21-jre/man/ja_JP/java.1", 0o644, b"page"),
        ]);
        result.unwrap();
        let out = temp.path().join("out");
        assert_eq!(fs::read(out.join("legal/a/LICENSE")).unwrap(), b"text");
        assert_eq!(fs::read(out.join("man/ja/java.1")).unwrap(), b"page");
        let mode = |name: &str| out.join(name).metadata().unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode("bin/java"), 0o755);
        assert_eq!(mode("legal/base/LICENSE"), 0o644);
    }

    #[test]
    fn entries_that_leave_the_archive_are_rejected_and_nothing_is_kept() {
        let cases: Vec<(&str, Vec<Item>)> = vec![
            ("parent", vec![File("top/../../evil", 0o644, b"x")]),
            ("absolute", vec![File("/top/evil", 0o644, b"x")]),
            ("absolute link", vec![Special("top/a", LINK, "/etc/passwd")]),
            (
                "climbing link",
                vec![Special("top/a", LINK, "../../a.tar.gz")],
            ),
            (
                // Lexically this stays inside; on disk it does not.
                "link through a link",
                vec![
                    File("top/a/b/c", 0o644, b"x"),
                    Special("top/a/b/up", LINK, "../.."),
                    Special("top/a/b/out", LINK, "up/../a.tar.gz"),
                ],
            ),
            ("dangling link", vec![Special("top/a", LINK, "missing")]),
            (
                "file under a link",
                vec![Special("top/a", LINK, "."), File("top/a/evil", 0o644, b"x")],
            ),
            (
                "hard link",
                vec![
                    File("top/x", 0o644, b"x"),
                    Special("top/a", tar::EntryType::Link, "top/x"),
                ],
            ),
            ("device", vec![Special("top/a", tar::EntryType::Char, "")]),
            (
                "duplicate",
                vec![File("top/a", 0o644, b"x"), File("top/a", 0o644, b"y")],
            ),
            (
                "second top directory",
                vec![File("top/a", 0o644, b"x"), File("other/a", 0o644, b"y")],
            ),
            ("no top directory", vec![File("java", 0o755, b"x")]),
            ("empty", vec![]),
        ];
        for (name, items) in cases {
            let (temp, result) = unpack(&items);
            assert!(result.is_err(), "{name}");
            assert!(!temp.path().join("out").exists(), "{name}");
            assert!(!temp.path().join("evil").exists(), "{name}");
        }
    }

    #[test]
    fn limits_apply_to_entries_files_and_the_whole_archive() {
        let error = |items: &[Item]| unpack(items).1.unwrap_err().to_string();
        let big = [0u8; 1001];
        assert!(error(&[File("top/a", 0o644, &big)]).contains("allowed size"));
        let half = [0u8; 800];
        assert!(
            error(&[File("top/a", 0o644, &half), File("top/b", 0o644, &half)])
                .contains("allowed size")
        );
        let names: Vec<String> = (0..21).map(|n| format!("top/{n}")).collect();
        let many: Vec<Item> = names.iter().map(|n| File(n, 0o644, b"")).collect();
        assert!(error(&many).contains("20 entries"));
    }

    #[test]
    fn a_cancelled_or_truncated_extraction_leaves_nothing_behind() {
        let (temp, result) = unpack(&[File("top/a", 0o644, b"content")]);
        result.unwrap();
        let archive = temp.path().join("a.tar.gz");
        let out = temp.path().join("second");
        let cancelled = tar_gz(&archive, &out, LIMITS, &mut || bail!("cancelled"));
        assert!(cancelled.is_err() && !out.exists());
        let bytes = fs::read(&archive).unwrap();
        fs::write(&archive, &bytes[..bytes.len() / 2]).unwrap();
        assert!(tar_gz(&archive, &out, LIMITS, &mut || Ok(())).is_err());
        assert!(!out.exists());
    }
}
