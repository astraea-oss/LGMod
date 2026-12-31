//! Turns an external instance's folder into a native one, by copying it or by
//! moving it.
//!
//! A journal on disk describes every step before it happens. Writing the new
//! workspace into it is the one commit point: whatever stops the work earlier,
//! the original is put back exactly where it was; anything later is completed.
//! Nothing here deletes the original. When it had to be copied to another
//! filesystem, the caller sends it to the Trash after the copy was verified.
use crate::{
    game_id::GameId,
    minecraft_instance::{MinecraftInstance, Origin},
    minecraft_native::{
        Manifest, NewInstance, choose_id, instances_directory, read_instance, secure_root,
    },
    minecraft_runtime::RuntimeSettings,
    session_report::write_atomic,
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    ffi::{CString, OsStr},
    fs::{self, File, FileTimes, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::ffi::OsStrExt,
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, symlink},
    },
    path::{Component, Path, PathBuf},
    time::{Duration, SystemTime},
};
use uuid::Uuid;
use walkdir::WalkDir;

const FORMAT: u32 = 1;
const JOURNAL_LIMIT: u64 = 256 << 20;
const STAGING_PREFIX: &str = ".adopting-";
/// Where a native instance keeps the files of Prism's own that came with it.
const PRISM_FOLDER: &str = "prism";
const GAME_FOLDER: &str = "minecraft";
const ENTRY_LIMIT: usize = 5_000_000;
/// Left free on the target, so that a copy never fills the disk completely.
const SPARE_BYTES: u64 = 256 << 20;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// The original stays as it is.
    Copy,
    Move,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Journal {
    format: u32,
    /// Also names the reservation, which a crash leaves behind.
    operation: String,
    token: String,
    mode: Mode,
    source_id: GameId,
    source: PathBuf,
    source_inode: u64,
    /// The game folder's name inside a Prism instance. CurseForge's instance
    /// folder is the game folder.
    game_folder: Option<String>,
    manifest: Manifest,
    staging: String,
    /// The original stays in place while its files are copied.
    copying: bool,
    /// The original as it was copied.
    fingerprint: Option<String>,
    /// The commit point: the workspace document of the new instance.
    published: Option<String>,
}

pub struct Request<'a> {
    pub data_dir: &'a Path,
    pub source: &'a MinecraftInstance,
    pub mode: Mode,
    pub runtime: RuntimeSettings,
    pub operation: &'a str,
    pub token: &'a str,
}

/// Called with the name of each step that was just completed. An error stops
/// the work there. Tests use it to fail or to crash at every step.
pub type Observer = Box<dyn FnMut(&'static str) -> Result<()> + Send>;

pub struct Adoption {
    data_dir: PathBuf,
    root: PathBuf,
    journal: Journal,
    observer: Option<Observer>,
}

fn journals_directory(data_dir: &Path) -> PathBuf {
    data_dir.join("minecraft/adoptions")
}

fn exists(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("inspect {}", path.display())),
    }
}
fn sync_directory(path: &Path) -> Result<()> {
    File::open(path)?
        .sync_all()
        .with_context(|| format!("save {}", path.display()))
}
/// Everything written to the filesystem of `path` is on disk afterwards.
pub(crate) fn sync_filesystem(path: &Path) -> Result<()> {
    if unsafe { libc::syncfs(File::open(path)?.as_raw_fd()) } != 0 {
        return Err(io::Error::last_os_error()).context("The files could not be saved to disk");
    }
    Ok(())
}
/// Never replaces anything, not even an empty folder.
pub(crate) fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    let path = |path: &Path| CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other);
    let (from, to) = (path(from)?, path(to)?);
    if unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
/// Renames and makes both folders durable.
fn relocate(from: &Path, to: &Path) -> Result<()> {
    rename_new(from, to)
        .with_context(|| format!("Cannot move {} to {}", from.display(), to.display()))?;
    for parent in [from.parent(), to.parent()].into_iter().flatten() {
        sync_directory(parent)?;
    }
    Ok(())
}

impl Adoption {
    /// Plans the work and writes the journal. No file of the original is
    /// touched. `is_free` is described at [`choose_id`]; callers serialize this.
    pub fn begin(
        request: Request,
        mut is_free: impl FnMut(&str) -> Result<bool>,
        observer: Option<Observer>,
    ) -> Result<Self> {
        let source = request.source;
        ensure!(
            source.capabilities().can_adopt,
            "Only instances of other launchers can be adopted"
        );
        let directory = &source.instance_directory;
        let game = source
            .game_directory
            .as_ref()
            .context("This instance has no game folder to adopt")?;
        ensure!(
            directory.canonicalize()? == *directory && directory.symlink_metadata()?.is_dir(),
            "The instance is not a plain folder"
        );
        // The manifest is written again at another path; it has to be exact.
        directory.to_str().context("Non-UTF8 instance directory")?;
        let game_folder = match source.origin() {
            Origin::Prism => Some(
                game.strip_prefix(directory)?
                    .to_str()
                    .context("Non-UTF8 game directory")?
                    .to_owned(),
            ),
            _ => {
                ensure!(game == directory, "Unexpected CurseForge game folder");
                None
            }
        };
        let mut manifest = Manifest::new(
            &NewInstance {
                name: name(&source.name),
                minecraft_version: source.minecraft_version.clone(),
                loader: source.loader.clone(),
            },
            request.runtime,
        )?;
        manifest.last_played = source.last_played;
        let root = secure_root(&instances_directory(request.data_dir))?;
        let data_dir = request.data_dir.canonicalize()?;
        ensure!(
            !directory.starts_with(&data_dir) && !data_dir.starts_with(directory),
            "The instance and LGMod's own data folder contain each other"
        );
        manifest.id = choose_id(&root, &manifest.name, &mut is_free)?;
        crate::paths::secure_directory(&journals_directory(&data_dir))?;
        let mut adoption = Self {
            data_dir,
            root,
            journal: Journal {
                format: FORMAT,
                operation: request.operation.into(),
                token: request.token.into(),
                mode: request.mode,
                source_id: source.game_id.clone(),
                source: directory.clone(),
                source_inode: directory.metadata()?.ino(),
                game_folder,
                manifest,
                staging: format!("{STAGING_PREFIX}{}", Uuid::new_v4()),
                copying: request.mode == Mode::Copy,
                fingerprint: None,
                published: None,
            },
            observer,
        };
        // Refuses what cannot be kept intact before anything is written.
        let entries = scan(directory)?;
        adoption.check_entries(&entries)?;
        let prepared = adoption.prepare();
        match prepared {
            Ok(()) => Ok(adoption),
            Err(error) => match adoption.roll_back(|| Ok(())) {
                Ok(()) => Err(error),
                Err(left) => Err(error.context(format!("{left:#}"))),
            },
        }
    }

    fn prepare(&mut self) -> Result<()> {
        self.save()?;
        self.step("journal")?;
        crate::paths::secure_directory(&self.staging())?;
        self.journal.manifest.write(&self.staging())?;
        self.step("staging")
    }

    pub fn operation(&self) -> &str {
        &self.journal.operation
    }
    pub fn token(&self) -> &str {
        &self.journal.token
    }
    pub fn mode(&self) -> Mode {
        self.journal.mode
    }
    pub fn source_id(&self) -> &GameId {
        &self.journal.source_id
    }
    pub fn source(&self) -> &Path {
        &self.journal.source
    }
    /// The original's game folder, which Java runs in.
    pub fn source_game(&self) -> PathBuf {
        match &self.journal.game_folder {
            Some(folder) => self.journal.source.join(folder),
            None => self.journal.source.clone(),
        }
    }
    pub fn staging(&self) -> PathBuf {
        self.root.join(&self.journal.staging)
    }
    /// Where the instance is once it is published.
    pub fn directory(&self) -> PathBuf {
        self.root.join(&self.journal.manifest.id)
    }
    pub fn game_id(&self) -> Result<GameId> {
        GameId::minecraft(&self.journal.manifest.id)
    }
    /// The game folder before publishing.
    pub fn staged_game(&self) -> PathBuf {
        self.staging().join(GAME_FOLDER)
    }
    /// The committed workspace document, if the commit point was passed.
    pub fn published(&self) -> Option<&str> {
        self.journal.published.as_deref()
    }
    /// The original still exists, although the user asked to move it.
    pub fn leaves_original(&self) -> bool {
        self.journal.mode == Mode::Move && self.journal.copying
    }

    fn step(&mut self, name: &'static str) -> Result<()> {
        match &mut self.observer {
            Some(observer) => observer(name),
            None => Ok(()),
        }
    }
    /// For steps that belong to the caller.
    pub fn observe(&mut self, name: &'static str) -> Result<()> {
        self.step(name)
    }
    fn journal_path(&self) -> PathBuf {
        journals_directory(&self.data_dir).join(format!("{}.json", self.journal.staging))
    }
    fn save(&self) -> Result<()> {
        write_atomic(&self.journal_path(), &self.journal)
            .context("The plan of this adoption could not be saved")
    }

    /// Where an entry of the original ends up inside the native instance.
    fn placed(&self, path: &Path) -> PathBuf {
        match &self.journal.game_folder {
            None => Path::new(GAME_FOLDER).join(path),
            Some(game) => match path.strip_prefix(game) {
                Ok(inside) => Path::new(GAME_FOLDER).join(inside),
                Err(_) => Path::new(PRISM_FOLDER).join(path),
            },
        }
    }

    /// Links are kept as links. `None` means this one works unchanged in its
    /// new place; otherwise the target it needs there.
    fn relinked(&self, link: &Path, target: &Path) -> Option<PathBuf> {
        let source = &self.journal.source;
        let base = source.join(link.parent().unwrap_or(Path::new("")));
        let full = normalized(&base.join(target));
        let inside = match full.strip_prefix(source) {
            Ok(inside) => Some(inside.to_owned()),
            // The same folder can be reached under another name.
            Err(_) => full
                .canonicalize()
                .ok()
                .and_then(|real| Some(real.strip_prefix(source).ok()?.to_owned())),
        };
        match inside {
            Some(inside) => {
                if target.is_relative() && self.stays_in_part(link, target, &inside) {
                    return None;
                }
                Some(self.directory().join(self.placed(&inside)))
            }
            None if target.is_absolute() => None,
            None => Some(full),
        }
    }

    /// The game folder and Prism's own files are placed separately. A relative
    /// link keeps working when it never leaves its part on the way.
    fn stays_in_part(&self, link: &Path, target: &Path, inside: &Path) -> bool {
        let in_game = |path: &Path| match &self.journal.game_folder {
            None => true,
            Some(game) => path.starts_with(game),
        };
        if in_game(link) != in_game(inside) {
            return false;
        }
        let root = usize::from(self.journal.game_folder.is_some() && in_game(link));
        let mut depth = link.components().count() - 1 - root;
        target.components().all(|component| match component {
            Component::ParentDir if depth == 0 => false,
            Component::ParentDir => {
                depth -= 1;
                true
            }
            Component::Normal(name) => {
                depth += 1;
                in_game(link) || self.journal.game_folder.as_deref().map(OsStr::new) != Some(name)
            }
            _ => true,
        })
    }

    fn check_entries(&self, entries: &[Entry]) -> Result<()> {
        let device = self.journal.source.metadata()?.dev();
        for entry in entries {
            if entry.kind == Kind::Other {
                bail!(
                    "{} is not a file, folder or link, so LGMod cannot copy it. Remove it first",
                    entry.path.display()
                );
            }
            if self.journal.mode == Mode::Copy {
                continue;
            }
            if entry.device != device {
                bail!(
                    "Another filesystem is mounted at {}. Copy this instance instead of moving it",
                    entry.path.display()
                );
            }
            if let Kind::Link(target) = &entry.kind
                && self.relinked(&entry.path, target).is_some()
            {
                bail!(
                    "The link {} would no longer work after a move. Copy this instance instead",
                    entry.path.display()
                );
            }
        }
        Ok(())
    }

    /// Moves the original with renames only. False means it is on another
    /// filesystem, so its files have to be copied. Callers must have made sure
    /// that nothing uses the instance.
    pub fn take_over(&mut self) -> Result<bool> {
        ensure!(
            self.journal.mode == Mode::Move && !self.journal.copying,
            "This instance is not being moved"
        );
        self.ensure_original()?;
        let staging = self.staging();
        let container = match &self.journal.game_folder {
            Some(_) => staging.join(PRISM_FOLDER),
            None => staging.join(GAME_FOLDER),
        };
        match rename_new(&self.journal.source, &container) {
            Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {
                self.journal.copying = true;
                self.save()?;
                self.step("cross-filesystem")?;
                return Ok(false);
            }
            result => result.with_context(|| {
                format!("Cannot move the folder {}", self.journal.source.display())
            })?,
        }
        self.step("taken")?;
        sync_directory(&staging)?;
        if let Some(parent) = self.journal.source.parent() {
            sync_directory(parent)?;
        }
        if let Some(game) = self.journal.game_folder.clone() {
            relocate(&container.join(game), &staging.join(GAME_FOLDER))?;
            self.step("game folder")?;
        }
        Ok(true)
    }

    /// Copies every file into the staging folder. `progress` receives the bytes
    /// so far and all of them, regularly, and can stop the copy.
    pub fn copy(&mut self, progress: &mut dyn FnMut(u64, u64) -> Result<()>) -> Result<()> {
        ensure!(
            self.journal.copying,
            "This instance is moved, and not copied"
        );
        self.ensure_original()?;
        let source = self.journal.source.clone();
        let staging = self.staging();
        let before = scan(&source)?;
        self.check_entries(&before)?;
        let verified = self.journal.mode == Mode::Move;
        let bytes: u64 = before.iter().map(|entry| entry.size).sum();
        let total = if verified { bytes * 2 } else { bytes };
        let mut copier = Copier {
            done: 0,
            total,
            remaining: bytes,
            space_checked: false,
            progress,
        };
        fs::create_dir(staging.join(GAME_FOLDER))?;
        if self.journal.game_folder.is_some() {
            fs::create_dir(staging.join(PRISM_FOLDER))?;
        }
        for entry in &before {
            if entry.path.as_os_str().is_empty()
                || self
                    .journal
                    .game_folder
                    .as_ref()
                    .is_some_and(|game| entry.path == Path::new(game))
            {
                continue;
            }
            let target = staging.join(self.placed(&entry.path));
            match &entry.kind {
                Kind::Directory => fs::create_dir(&target)
                    .with_context(|| format!("create {}", target.display()))?,
                Kind::Link(link) => {
                    let link = self
                        .relinked(&entry.path, link)
                        .unwrap_or_else(|| link.clone());
                    symlink(&link, &target)
                        .with_context(|| format!("create {}", target.display()))?;
                }
                Kind::File => copier.file(&source.join(&entry.path), &target, entry)?,
                Kind::Other => unreachable!("refused above"),
            }
        }
        // Last, because filling a folder changes its time, and a read-only one
        // could not be filled.
        for entry in before.iter().rev() {
            if entry.kind == Kind::Directory {
                entry.apply(&File::open(staging.join(self.placed(&entry.path)))?)?;
            }
        }
        self.step("copied")?;
        sync_filesystem(&staging)?;
        if verified {
            for entry in before.iter().filter(|entry| entry.kind == Kind::File) {
                copier.compare(
                    &source.join(&entry.path),
                    &staging.join(self.placed(&entry.path)),
                )?;
            }
        }
        self.step("verified")?;
        self.journal.fingerprint = Some(fingerprint(&before)?);
        self.ensure_unchanged()?;
        self.save()?;
        self.step("copy recorded")
    }

    fn ensure_original(&self) -> Result<()> {
        let source = &self.journal.source;
        ensure!(
            source
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir() && m.ino() == self.journal.source_inode),
            "The original folder {} was moved or replaced",
            source.display()
        );
        Ok(())
    }

    /// Fails when anything in the original changed since it was copied, for
    /// example because its launcher started the game.
    pub fn ensure_unchanged(&self) -> Result<()> {
        self.ensure_original()?;
        ensure!(
            Some(fingerprint(&scan(&self.journal.source)?)?) == self.journal.fingerprint,
            "Files of the original instance changed. Close its launcher and try again"
        );
        Ok(())
    }

    /// The commit point. Afterwards only [`Self::finish`] is left, together
    /// with saving `document` as the new instance's workspace. When this fails,
    /// call [`Self::roll_back`].
    pub fn publish(&mut self, document: String) -> Result<MinecraftInstance> {
        relocate(&self.staging(), &self.directory())?;
        self.step("placed")?;
        let instance = read_instance(&self.directory(), &self.journal.manifest.id)?;
        ensure!(
            instance.game_directory.is_some(),
            "The adopted game folder is missing"
        );
        self.journal.published = Some(document);
        self.save()?;
        self.step("published")?;
        Ok(instance)
    }

    /// Restores the state before [`Self::begin`]. It can be repeated after a
    /// crash or a failure. An error means that files are still in LGMod's
    /// folder; the journal then stays, and the next start tries again.
    ///
    /// `release` gives up what the caller still holds for this operation. It
    /// runs before the journal goes, so that a crash cannot leave it behind.
    pub fn roll_back(mut self, release: impl FnOnce() -> Result<()>) -> Result<()> {
        self.undo()?;
        release()?;
        self.finish()
    }

    fn undo(&mut self) -> Result<()> {
        // First of all, or a restart would try to complete what this undoes.
        // Not written needlessly: a full disk may be the reason for undoing.
        self.journal.published = None;
        let path = self.journal_path();
        if exists(&path)? && !read_journal(&path).is_ok_and(|saved| saved.published.is_none()) {
            self.save()?;
        }
        self.step("rolling back")?;
        let staging = self.staging();
        if exists(&self.directory())? {
            // No longer an instance that anything can find.
            relocate(&self.directory(), &staging)?;
            self.step("withdrawn")?;
        }
        if !exists(&staging)? {
            return Ok(());
        }
        if self.journal.copying {
            self.ensure_original().with_context(|| {
                format!(
                    "LGMod kept its copy at {}. Delete that folder if you do not need it",
                    staging.display()
                )
            })?;
            remove_copy(&staging)?;
        } else {
            self.return_original(&staging)?;
            // Only LGMod's own files are left. A folder would be a surprise,
            // and makes this fail instead of being deleted.
            for entry in fs::read_dir(&staging)? {
                let entry = entry?;
                if !entry.file_type()?.is_dir() {
                    fs::remove_file(entry.path())?;
                }
            }
            fs::remove_dir(&staging)?;
        }
        sync_directory(&self.root)?;
        self.step("rolled back")
    }

    fn return_original(&mut self, staging: &Path) -> Result<()> {
        let source = self.journal.source.clone();
        let game = staging.join(GAME_FOLDER);
        let container = match self.journal.game_folder.clone() {
            None => game,
            Some(name) => {
                let container = staging.join(PRISM_FOLDER);
                if exists(&game)? {
                    relocate(&game, &container.join(name))?;
                    self.step("game folder returned")?;
                }
                container
            }
        };
        if exists(&container)? {
            relocate(&container, &source).with_context(|| {
                format!(
                    "The instance could not be returned to {}. Its files are safe at {}",
                    source.display(),
                    container.display()
                )
            })?;
            self.step("returned")?;
        }
        Ok(())
    }

    /// Forgets the journal, once nothing is left to undo or to complete.
    pub fn finish(self) -> Result<()> {
        match fs::remove_file(self.journal_path()) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(error).context("The finished adoption could not be recorded");
            }
            _ => {}
        }
        let directory = journals_directory(&self.data_dir);
        if directory.exists() {
            sync_directory(&directory)?;
        }
        Ok(())
    }
}

/// Adoptions that a crash or a failed rollback left. Unreadable journals are
/// returned as errors and stay, because files may depend on them.
pub fn unfinished(data_dir: &Path) -> Result<Vec<Result<Adoption>>> {
    let directory = journals_directory(data_dir);
    if !directory.try_exists()? {
        return Ok(vec![]);
    }
    let data_dir = data_dir.canonicalize()?;
    let root = secure_root(&instances_directory(&data_dir))?;
    let mut found = Vec::new();
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if path.extension() != Some(OsStr::new("json")) {
            // A journal that was never completely written describes nothing.
            continue;
        }
        found.push(
            read_journal(&path)
                .map(|journal| Adoption {
                    data_dir: data_dir.clone(),
                    root: root.clone(),
                    journal,
                    observer: None,
                })
                .with_context(|| {
                    format!("Cannot read the interrupted adoption {}", path.display())
                }),
        );
    }
    Ok(found)
}

fn read_journal(path: &Path) -> Result<Journal> {
    let journal: Journal =
        serde_json::from_reader(crate::minecraft::plain_file(path, JOURNAL_LIMIT)?)?;
    ensure!(journal.format == FORMAT, "Unsupported format");
    // These become paths that are renamed and removed.
    let staging = journal.staging.strip_prefix(STAGING_PREFIX);
    ensure!(
        staging.is_some_and(|id| Uuid::parse_str(id).is_ok())
            && path.file_stem() == Some(OsStr::new(&journal.staging))
            && GameId::minecraft(&journal.manifest.id).is_ok()
            && journal.source.is_absolute()
            && journal
                .game_folder
                .as_ref()
                .is_none_or(|name| [GAME_FOLDER, ".minecraft"].contains(&name.as_str())),
        "Unexpected content"
    );
    Ok(journal)
}

/// Prism and CurseForge allow longer names than native instances do.
fn name(name: &str) -> String {
    let line = name.split(char::is_control).collect::<Vec<_>>().join(" ");
    let name: String = line.trim().chars().take(120).collect();
    let name = name.trim();
    if name.is_empty() { "Instance" } else { name }.to_owned()
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
enum Kind {
    Directory,
    File,
    Link(PathBuf),
    Other,
}

/// One entry of the original, relative to its folder.
#[derive(Clone, Debug)]
struct Entry {
    path: PathBuf,
    kind: Kind,
    device: u64,
    inode: u64,
    size: u64,
    mode: u32,
    modified: SystemTime,
    changed: (i64, i64),
}

impl Entry {
    fn apply(&self, file: &File) -> Result<()> {
        // Set-user-ID bits have no use in game files.
        file.set_permissions(fs::Permissions::from_mode(self.mode & 0o777))?;
        file.set_times(FileTimes::new().set_modified(self.modified))?;
        Ok(())
    }
}

/// Everything below `root`, parents first. Links are never followed.
fn scan(root: &Path) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for entry in WalkDir::new(root).follow_links(false).sort_by_file_name() {
        let entry = entry.context("Cannot read every file of the instance")?;
        let metadata = entry.path().symlink_metadata()?;
        let kind = if metadata.is_dir() {
            Kind::Directory
        } else if metadata.is_file() {
            Kind::File
        } else if metadata.is_symlink() {
            Kind::Link(fs::read_link(entry.path())?)
        } else {
            Kind::Other
        };
        entries.push(Entry {
            path: entry.path().strip_prefix(root)?.to_owned(),
            size: if kind == Kind::File {
                metadata.len()
            } else {
                0
            },
            kind,
            device: metadata.dev(),
            inode: metadata.ino(),
            mode: metadata.mode(),
            modified: metadata.modified()?,
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        });
        ensure!(
            entries.len() <= ENTRY_LIMIT,
            "The instance has too many files"
        );
    }
    Ok(entries)
}

/// Device numbers are left out: they can change with a reboot.
fn fingerprint(entries: &[Entry]) -> Result<String> {
    let mut hasher = Sha256::new();
    for entry in entries {
        hasher.update(serde_json::to_vec(&(
            entry.path.as_os_str().as_bytes(),
            match &entry.kind {
                Kind::Directory => "directory".as_bytes().to_vec(),
                Kind::File => "file".as_bytes().to_vec(),
                Kind::Link(target) => [b"link ", target.as_os_str().as_bytes()].concat(),
                Kind::Other => "other".as_bytes().to_vec(),
            },
            entry.inode,
            entry.size,
            entry.mode,
            entry
                .modified
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or(Duration::ZERO)
                .as_nanos()
                .to_string(),
            entry.changed,
        ))?);
        hasher.update(b"\n");
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Resolves `..` by name only, for paths whose folders are known to be plain.
fn normalized(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                result.pop();
            }
            Component::CurDir => {}
            other => result.push(other),
        }
    }
    result
}

struct Copier<'a> {
    done: u64,
    total: u64,
    /// Bytes that still have to be written.
    remaining: u64,
    space_checked: bool,
    progress: &'a mut dyn FnMut(u64, u64) -> Result<()>,
}

fn open_plain(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .with_context(|| format!("Cannot read {}", path.display()))?;
    ensure!(
        file.metadata()?.is_file(),
        "{} changed while it was copied",
        path.display()
    );
    Ok(file)
}
fn read(file: &mut File, buffer: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        match file.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(count) => filled += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(filled)
}

impl Copier<'_> {
    fn advance(&mut self, bytes: u64) -> Result<()> {
        self.done += bytes;
        (self.progress)(self.done, self.total)
    }

    fn file(&mut self, source: &Path, target: &Path, entry: &Entry) -> Result<()> {
        self.advance(0)?;
        let mut from = open_plain(source)?;
        let mut to = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(target)
            .with_context(|| format!("create {}", target.display()))?;
        // Shares the data where the filesystem can, which costs no space.
        if entry.size > 0
            && unsafe { libc::ioctl(to.as_raw_fd(), libc::FICLONE, from.as_raw_fd()) } == 0
        {
            self.advance(entry.size)?;
        } else {
            self.ensure_space(target)?;
            let mut buffer = vec![0u8; 1 << 20];
            let mut copied = 0u64;
            loop {
                let count = read(&mut from, &mut buffer)
                    .with_context(|| format!("Cannot read {}", source.display()))?;
                if count == 0 {
                    break;
                }
                copied += count as u64;
                ensure!(
                    copied <= entry.size,
                    "{} changed while it was copied",
                    source.display()
                );
                to.write_all(&buffer[..count])
                    .with_context(|| format!("Cannot write {}", target.display()))?;
                self.advance(count as u64)?;
            }
            ensure!(
                copied == entry.size,
                "{} changed while it was copied",
                source.display()
            );
        }
        self.remaining = self.remaining.saturating_sub(entry.size);
        entry.apply(&to)
    }

    fn ensure_space(&mut self, target: &Path) -> Result<()> {
        if std::mem::replace(&mut self.space_checked, true) {
            return Ok(());
        }
        let free = crate::disk_space::free(target.parent().context("Invalid target")?)?;
        ensure!(
            free >= self.remaining.saturating_add(SPARE_BYTES),
            "Not enough disk space: the copy needs {} MB, and {} MB are free",
            (self.remaining + SPARE_BYTES) >> 20,
            free >> 20
        );
        Ok(())
    }

    /// Reads both files again after the copy was written to disk.
    fn compare(&mut self, source: &Path, target: &Path) -> Result<()> {
        let (mut from, mut to) = (open_plain(source)?, open_plain(target)?);
        unsafe { libc::posix_fadvise(to.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
        let (mut expected, mut actual) = (vec![0u8; 1 << 20], vec![0u8; 1 << 20]);
        loop {
            let count = read(&mut from, &mut expected)
                .with_context(|| format!("Cannot read {}", source.display()))?;
            let other = read(&mut to, &mut actual)
                .with_context(|| format!("Cannot read {}", target.display()))?;
            ensure!(
                expected[..count] == actual[..other],
                "The copy of {} differs from the original",
                source.display()
            );
            if count == 0 {
                return Ok(());
            }
            self.advance(count as u64)?;
        }
    }
}

/// Copied folders can be read-only, which would keep their files.
fn remove_copy(root: &Path) -> Result<()> {
    for entry in WalkDir::new(root).follow_links(false) {
        let entry = entry?;
        if entry.file_type().is_dir() {
            fs::set_permissions(entry.path(), fs::Permissions::from_mode(0o700))?;
        }
    }
    fs::remove_dir_all(root).with_context(|| format!("Cannot remove {}", root.display()))
}

#[cfg(test)]
#[path = "minecraft_adopt_tests.rs"]
mod tests;
