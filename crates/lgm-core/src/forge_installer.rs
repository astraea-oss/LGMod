//! The official installers of NeoForge and of Forge since late 1.12.2: a jar
//! with an `install_profile.json`, the loader's version metadata, and usually
//! some steps that build the loader's Minecraft on the player's computer.
//! This reads them and works out exact commands; it never runs anything.
use crate::{
    extract::{Limits, Tree},
    minecraft::plain_file,
    minecraft_profile::{Coordinate, Library, valid_sha1},
};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

const ARCHIVE_LIMIT: u64 = 256 << 20;
const LIMITS: Limits = Limits {
    entries: 4096,
    file_bytes: 256 << 20,
    total_bytes: 1 << 30,
};
const SIDE: &str = "client";

/// An installer jar.
pub struct Archive(zip::ZipArchive<File>);
impl Archive {
    pub fn open(path: &Path) -> Result<Self> {
        zip::ZipArchive::new(plain_file(path, ARCHIVE_LIMIT)?)
            .map(Self)
            .context("The installer is not a readable jar")
    }
    pub fn read(&mut self, name: &str, limit: u64) -> Result<Vec<u8>> {
        let entry = self
            .0
            .by_name(name)
            .with_context(|| format!("The installer has no {name}"))?;
        let mut bytes = Vec::new();
        entry.take(limit + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= limit,
            "{name} in the installer is too large"
        );
        Ok(bytes)
    }
    /// Unpacks the files for which `place` gives a path into `root`, which must
    /// not exist yet. On failure nothing is left behind.
    pub fn unpack(
        &mut self,
        root: &Path,
        check: &mut dyn FnMut() -> Result<()>,
        place: impl Fn(&str) -> Option<&str>,
    ) -> Result<()> {
        let mut tree = Tree::create(root, LIMITS)?;
        for index in 0..self.0.len() {
            let mut entry = self.0.by_index(index)?;
            let name = entry.name()?.into_owned();
            if entry.is_file()
                && let Some(path) = place(&name)
            {
                tree.file(Path::new(path), false, &mut entry, check)?;
            }
        }
        tree.finish()
    }
}

/// The class `java -jar` would start.
pub fn main_class(jar: &Path) -> Result<String> {
    let manifest = Archive::open(jar)?.read("META-INF/MANIFEST.MF", 1 << 20)?;
    // Long lines continue on the next one after a space.
    let manifest = String::from_utf8_lossy(&manifest)
        .replace("\r\n", "\n")
        .replace("\n ", "");
    manifest
        .lines()
        .take_while(|line| !line.is_empty())
        .find_map(|line| line.strip_prefix("Main-Class:"))
        .map(|name| name.trim().to_owned())
        .with_context(|| format!("{} has no main class", jar.display()))
}

/// `install_profile.json`.
#[derive(Debug)]
pub struct InstallProfile {
    minecraft: String,
    version_entry: String,
    libraries: Vec<Library>,
    data: BTreeMap<String, Data>,
    processors: Vec<ProcessorEntry>,
}
#[derive(Debug, Deserialize)]
struct Contents {
    spec: u32,
    minecraft: String,
    json: String,
    libraries: serde_json::Value,
    #[serde(default)]
    data: BTreeMap<String, Data>,
    #[serde(default)]
    processors: Vec<ProcessorEntry>,
}
#[derive(Debug, Deserialize)]
struct Data {
    /// `[Maven name]`, `'text'`, or the name of a file in the installer.
    client: String,
}
#[derive(Debug, Deserialize)]
struct ProcessorEntry {
    /// Missing means both.
    sides: Option<Vec<String>>,
    jar: String,
    #[serde(default)]
    classpath: Vec<String>,
    #[serde(default)]
    args: Vec<String>,
    /// File to SHA-1. Many installers give none.
    #[serde(default)]
    outputs: BTreeMap<String, String>,
}

fn artifact_name(value: &str) -> Option<&str> {
    value.strip_prefix('[')?.strip_suffix(']')
}

impl InstallProfile {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let value: serde_json::Value =
            serde_json::from_slice(bytes).context("The installer's profile is not valid")?;
        ensure!(
            value.get("versionInfo").is_none(),
            "This installer uses Forge's older format"
        );
        let contents: Contents =
            serde_json::from_value(value).context("The installer's profile is not valid")?;
        ensure!(
            contents.spec <= 1,
            "This installer uses a newer format than LGMod supports"
        );
        Ok(Self {
            minecraft: contents.minecraft,
            version_entry: contents.json.trim_start_matches('/').to_owned(),
            libraries: Library::list(contents.libraries)?,
            data: contents.data,
            processors: contents.processors,
        })
    }
    /// The Minecraft version it was made for.
    pub fn minecraft(&self) -> &str {
        &self.minecraft
    }
    /// Where the loader's own version metadata is inside the installer.
    pub fn version_entry(&self) -> &str {
        &self.version_entry
    }
    /// What the steps need. Without an address, the installer contains the file
    /// under `maven/`, or a step creates it.
    pub fn libraries(&self) -> &[Library] {
        &self.libraries
    }
    /// Files in the installer that the steps read, to be unpacked under the same
    /// names into [`Places::data`].
    pub fn embedded_data(&self) -> Result<BTreeSet<String>> {
        self.data
            .values()
            .map(|data| data.client.as_str())
            .filter(|value| artifact_name(value).is_none() && !value.starts_with('\''))
            .map(|value| {
                let name = value.trim_start_matches('/');
                crate::projection::validate_destination(name)?;
                Ok(name.to_owned())
            })
            .collect()
    }
    /// The steps for the game itself, in order. Server steps are left out.
    pub fn client_processors(&self) -> impl Iterator<Item = Processor<'_>> {
        self.processors
            .iter()
            .filter(|entry| {
                entry
                    .sides
                    .as_ref()
                    .is_none_or(|sides| sides.iter().any(|side| side == SIDE))
            })
            .map(|entry| Processor {
                profile: self,
                entry,
            })
    }
}

/// Where a step finds its files.
pub struct Places<'a> {
    /// The parent of `libraries`; steps rely on that name.
    pub root: &'a Path,
    pub libraries: &'a Path,
    /// Contains the unpacked [`InstallProfile::embedded_data`].
    pub data: &'a Path,
    pub installer: &'a Path,
    pub minecraft_jar: &'a Path,
    /// The location of one library, given its path in the library folder.
    pub artifact: &'a dyn Fn(&str) -> PathBuf,
}

#[derive(Clone, Copy)]
pub struct Processor<'a> {
    profile: &'a InstallProfile,
    entry: &'a ProcessorEntry,
}
/// One step, ready to run. It starts the main class of the first jar.
#[derive(Debug)]
pub struct Command {
    /// The tool's name, for messages.
    pub name: String,
    pub class_path: Vec<PathBuf>,
    pub arguments: Vec<String>,
    /// Library paths among the arguments: files the step reads or creates.
    pub artifacts: Vec<String>,
    /// Library path and SHA-1 of what the step creates, as far as published.
    pub outputs: Vec<(String, String)>,
    mappings: Option<String>,
}
impl Command {
    /// The library path at which this step would only save an exact copy of
    /// Mojang's client mappings, by contacting Mojang itself.
    pub fn mojang_mappings(&self) -> Option<&str> {
        self.mappings.as_deref()
    }
}

fn utf8(path: &Path) -> Result<String> {
    Ok(path
        .to_str()
        .with_context(|| format!("{} is not valid UTF-8", path.display()))?
        .to_owned())
}

impl Processor<'_> {
    pub fn command(&self, places: &Places<'_>) -> Result<Command> {
        let entry = self.entry;
        let class_path = [&entry.jar]
            .into_iter()
            .chain(&entry.classpath)
            .map(|name| Ok((places.artifact)(&Coordinate::parse(name)?.path())))
            .collect::<Result<_>>()?;
        let mut artifacts = Vec::new();
        let arguments = entry
            .args
            .iter()
            .map(|argument| self.value(argument, places, &mut artifacts))
            .collect::<Result<Vec<_>>>()?;
        let outputs = entry
            .outputs
            .iter()
            .map(|(file, sha1)| {
                let mut path = Vec::new();
                self.value(file, places, &mut path)?;
                let sha1 = self.value(sha1, places, &mut Vec::new())?;
                ensure!(
                    path.len() == 1 && valid_sha1(&sha1),
                    "The installer describes the result of a step in a way LGMod does not support"
                );
                Ok((path.remove(0), sha1.to_ascii_lowercase()))
            })
            .collect::<Result<_>>()?;
        Ok(Command {
            name: entry.jar.split(':').nth(1).unwrap_or(&entry.jar).to_owned(),
            mappings: self.mappings(&artifacts),
            class_path,
            arguments,
            artifacts,
            outputs,
        })
    }

    fn mappings(&self, artifacts: &[String]) -> Option<String> {
        let arguments = &self.entry.args;
        let mut downloads = false;
        for pair in arguments.chunks(2) {
            match [pair.first()?.as_str(), pair.get(1)?.as_str()] {
                ["--task", "DOWNLOAD_MOJMAPS"] => downloads = true,
                ["--version" | "--side" | "--output", _] => {}
                // Anything else, such as --sanitize, changes the file.
                _ => return None,
            }
        }
        match artifacts {
            [output] if downloads && self.entry.outputs.is_empty() => Some(output.clone()),
            _ => None,
        }
    }

    /// `[name]` alone is a library. Elsewhere `{KEY}` is replaced once, text in
    /// single quotes is kept, and a backslash protects the next character.
    fn value(
        &self,
        text: &str,
        places: &Places<'_>,
        artifacts: &mut Vec<String>,
    ) -> Result<String> {
        if let Some(name) = artifact_name(text) {
            return self.artifact(name, places, artifacts);
        }
        let mut result = String::with_capacity(text.len());
        let mut characters = text.chars();
        let unfinished = || format!("The installer contains an invalid argument: {text}");
        while let Some(character) = characters.next() {
            match character {
                '\\' => result.push(characters.next().with_context(unfinished)?),
                '\'' => loop {
                    match characters.next().with_context(unfinished)? {
                        '\'' => break,
                        character => result.push(character),
                    }
                },
                '{' => {
                    let mut key = String::new();
                    loop {
                        match characters.next().with_context(unfinished)? {
                            '}' => break,
                            character => key.push(character),
                        }
                    }
                    result.push_str(&self.key(&key, places, artifacts)?);
                }
                character => result.push(character),
            }
        }
        Ok(result)
    }

    fn artifact(
        &self,
        name: &str,
        places: &Places<'_>,
        artifacts: &mut Vec<String>,
    ) -> Result<String> {
        let path = Coordinate::parse(name)?.path();
        let location = utf8(&(places.artifact)(&path))?;
        artifacts.push(path);
        Ok(location)
    }

    fn key(&self, key: &str, places: &Places<'_>, artifacts: &mut Vec<String>) -> Result<String> {
        Ok(match key {
            "SIDE" => SIDE.into(),
            "MINECRAFT_JAR" => utf8(places.minecraft_jar)?,
            "MINECRAFT_VERSION" => self.profile.minecraft.clone(),
            "ROOT" => utf8(places.root)?,
            "INSTALLER" => utf8(places.installer)?,
            "LIBRARY_DIR" => utf8(places.libraries)?,
            key => {
                let Some(data) = self.profile.data.get(key) else {
                    bail!(
                        "The installer uses the value \u{201c}{key}\u{201d}, which LGMod does not know"
                    );
                };
                let value = data.client.as_str();
                if let Some(name) = artifact_name(value) {
                    self.artifact(name, places, artifacts)?
                } else if let Some(text) = value.strip_prefix('\'') {
                    text.strip_suffix('\'').unwrap_or(text).into()
                } else {
                    utf8(&places.data.join(value.trim_start_matches('/')))?
                }
            }
        })
    }
}

#[cfg(test)]
#[path = "forge_installer_tests.rs"]
mod tests;
