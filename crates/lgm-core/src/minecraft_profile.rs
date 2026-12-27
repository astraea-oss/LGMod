//! Mojang's version metadata: what one Minecraft version needs and how it is
//! started. A mod loader describes itself in the same format and is merged on
//! top with [`Profile::merge`]. Nothing here touches the network or the disk.
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

#[path = "minecraft_profile_legacy_forge.rs"]
pub mod legacy_forge;

pub const MOJANG_LIBRARIES: &str = "https://libraries.minecraft.net/";
/// Far above the largest official file, to stop absurd metadata early.
const FILE_LIMIT: u64 = 1 << 30;

/// A version as published. Unknown fields are ignored, and everything a loader
/// may leave out is optional.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    id: String,
    inherits_from: Option<String>,
    #[serde(rename = "type", default)]
    kind: String,
    main_class: Option<String>,
    java_version: Option<JavaVersion>,
    asset_index: Option<AssetIndex>,
    downloads: Option<VersionDownloads>,
    logging: Option<Logging>,
    #[serde(default)]
    libraries: Vec<LibraryEntry>,
    /// Until 1.12.2, instead of `arguments`.
    minecraft_arguments: Option<String>,
    #[serde(default)]
    arguments: Arguments,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct JavaVersion {
    major_version: u32,
}
#[derive(Clone, Debug, Deserialize)]
struct VersionDownloads {
    client: Option<Download>,
    client_mappings: Option<Download>,
}
#[derive(Clone, Debug, Deserialize)]
struct Download {
    url: String,
    sha1: String,
    size: u64,
}
#[derive(Clone, Debug, Deserialize)]
pub struct AssetIndex {
    pub id: String,
    pub url: String,
    pub sha1: String,
    pub size: u64,
}
#[derive(Clone, Debug, Deserialize)]
struct Logging {
    client: Option<ClientLogging>,
}
#[derive(Clone, Debug, Deserialize)]
struct ClientLogging {
    argument: String,
    file: LoggingFile,
}
#[derive(Clone, Debug, Deserialize)]
struct LoggingFile {
    id: String,
    url: String,
    sha1: String,
    size: u64,
}
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Arguments {
    #[serde(default)]
    game: Vec<Argument>,
    #[serde(default)]
    jvm: Vec<Argument>,
    /// Mojang's defaults for arguments a player may change (26.3 and later).
    #[serde(default)]
    default_user_jvm: Vec<Argument>,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
enum Argument {
    Plain(String),
    Conditional {
        #[serde(default)]
        rules: Vec<Rule>,
        value: Values,
    },
}
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
enum Values {
    One(String),
    Many(Vec<String>),
}
#[derive(Clone, Debug, Deserialize)]
struct LibraryEntry {
    name: String,
    downloads: Option<LibraryDownloads>,
    /// A Maven repository, used by loaders instead of `downloads`.
    url: Option<String>,
    /// More repositories, for when that one does not have the file.
    #[serde(skip)]
    mirrors: Vec<String>,
    sha1: Option<String>,
    size: Option<u64>,
    /// Which classifier holds shared libraries to unpack, by system name.
    #[serde(default)]
    natives: BTreeMap<String, String>,
    #[serde(default)]
    extract: Extract,
    #[serde(default)]
    rules: Vec<Rule>,
}
#[derive(Clone, Debug, Deserialize)]
struct LibraryDownloads {
    artifact: Option<ArtifactEntry>,
    #[serde(default)]
    classifiers: BTreeMap<String, ArtifactEntry>,
}
#[derive(Clone, Debug, Deserialize)]
struct ArtifactEntry {
    path: Option<String>,
    /// Empty for files a loader's installer supplies itself.
    #[serde(default)]
    url: String,
    #[serde(default)]
    sha1: String,
    size: Option<u64>,
}
#[derive(Clone, Debug, Default, Deserialize)]
struct Extract {
    #[serde(default)]
    exclude: Vec<String>,
}
#[derive(Clone, Debug, Deserialize)]
struct Rule {
    action: Action,
    #[serde(default)]
    os: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    features: BTreeMap<String, bool>,
}
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Action {
    Allow,
    Disallow,
}

/// What the launch offers that rules can ask about.
#[derive(Clone, Copy, Debug)]
pub struct Environment<'a> {
    /// As Rust names it, such as `x86_64`.
    pub architecture: &'a str,
    pub custom_resolution: bool,
}
impl Environment<'_> {
    /// No rules means allowed. Otherwise the last matching rule decides, and
    /// nothing matching means not allowed.
    fn allows(&self, rules: &[Rule]) -> bool {
        rules.is_empty()
            || rules
                .iter()
                .rfind(|rule| self.matches(rule))
                .is_some_and(|rule| rule.action == Action::Allow)
    }
    /// Conditions LGMod does not know never match.
    fn matches(&self, rule: &Rule) -> bool {
        rule.os.iter().all(|(key, value)| match key.as_str() {
            "name" => value == "linux",
            "arch" => value == self.architecture,
            _ => false,
        }) && rule
            .features
            .iter()
            .all(|(name, wanted)| match name.as_str() {
                "has_custom_resolution" => *wanted == self.custom_resolution,
                _ => !wanted,
            })
    }
    fn arguments(&self, arguments: &[Argument]) -> Vec<String> {
        let mut result = Vec::new();
        for argument in arguments {
            match argument {
                Argument::Plain(value) => result.push(value.clone()),
                Argument::Conditional { rules, value } if self.allows(rules) => match value {
                    Values::One(value) => result.push(value.clone()),
                    Values::Many(values) => result.extend(values.iter().cloned()),
                },
                Argument::Conditional { .. } => {}
            }
        }
        result
    }
}

/// `group:artifact:version[:classifier][@extension]`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Coordinate {
    group: String,
    artifact: String,
    version: String,
    classifier: Option<String>,
    extension: String,
}
impl Coordinate {
    pub fn parse(name: &str) -> Result<Self> {
        let invalid = || format!("\u{201c}{name}\u{201d} is not a valid library name");
        let (coordinate, extension) = name.split_once('@').unwrap_or((name, "jar"));
        let parts = coordinate.split(':').collect::<Vec<_>>();
        ensure!((3..=4).contains(&parts.len()), invalid());
        for part in parts.iter().chain([&extension]) {
            ensure!(
                !part.is_empty()
                    && !part.contains("..")
                    && !part.starts_with('.')
                    && part
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c)),
                invalid()
            );
        }
        Ok(Self {
            group: parts[0].into(),
            artifact: parts[1].into(),
            version: parts[2].into(),
            classifier: parts.get(3).map(|&part| part.into()),
            extension: extension.into(),
        })
    }
    /// The path inside a Maven repository and inside the shared library cache.
    pub fn path(&self) -> String {
        let classifier = match &self.classifier {
            Some(classifier) => format!("-{classifier}"),
            None => String::new(),
        };
        format!(
            "{}/{artifact}/{version}/{artifact}-{version}{classifier}.{}",
            self.group.replace('.', "/"),
            self.extension,
            artifact = self.artifact,
            version = self.version,
        )
    }
    /// Files that replace each other when their versions differ. Dropping the
    /// classifier would lose native libraries.
    fn identity(&self) -> (String, String, Option<String>, String) {
        (
            self.group.clone(),
            self.artifact.clone(),
            self.classifier.clone(),
            self.extension.clone(),
        )
    }
}

/// A file in the shared library cache.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Library {
    /// Relative to the library cache.
    pub path: PathBuf,
    /// Tried in order. Empty when a loader's installer has to supply the file.
    pub urls: Vec<String>,
    /// As published with the profile.
    pub sha1: Option<String>,
    pub size: Option<u64>,
}
impl Library {
    /// A file of a Maven repository, such as `https://maven.example/`.
    pub fn from_maven(
        name: &str,
        repository: &str,
        sha1: Option<String>,
        size: Option<u64>,
    ) -> Result<Self> {
        let path = Coordinate::parse(name)?.path();
        Ok(Self {
            urls: vec![format!("{}/{path}", repository.trim_end_matches('/'))],
            path: path.into(),
            sha1,
            size,
        })
    }
    /// The jars of a `libraries` list, all of them: unlike a class path, a
    /// loader's installer can need several versions of one library.
    pub fn list(value: serde_json::Value) -> Result<Vec<Self>> {
        serde_json::from_value::<Vec<LibraryEntry>>(value)
            .context("The library list is not valid")?
            .iter()
            .map(|entry| {
                entry.library(
                    &Coordinate::parse(&entry.name)?,
                    entry.downloads.as_ref().and_then(|d| d.artifact.as_ref()),
                )
            })
            .collect()
    }
}
/// A jar whose shared libraries are unpacked for each session.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NativeLibrary {
    pub library: Library,
    pub exclude: Vec<String>,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LogConfiguration {
    pub id: String,
    /// Contains `${path}`.
    pub argument: String,
    pub url: String,
    pub sha1: String,
    pub size: u64,
}

/// Everything one version needs on this computer, with placeholders such as
/// `${classpath}` still in its arguments.
#[derive(Clone, Debug)]
pub struct Requirements {
    pub id: String,
    pub kind: String,
    pub main_class: String,
    /// The Minecraft jar itself.
    pub client: Library,
    pub asset_index: AssetIndex,
    pub logging: Option<LogConfiguration>,
    /// In class path order, without the Minecraft jar.
    pub libraries: Vec<Library>,
    pub natives: Vec<NativeLibrary>,
    pub jvm_arguments: Vec<String>,
    pub default_user_jvm_arguments: Vec<String>,
    pub game_arguments: Vec<String>,
}

/// Names from metadata that become file names.
fn plain_name(label: &str, name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.len() <= 128
            && !name.starts_with('.')
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || " ._+-".contains(c)),
        "The {label} name in the version metadata is not valid"
    );
    Ok(())
}
pub fn valid_sha1(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|b| b.is_ascii_hexdigit())
}
fn published(sha1: &str, size: Option<u64>) -> Result<()> {
    ensure!(
        valid_sha1(sha1),
        "The version metadata contains an invalid checksum"
    );
    ensure!(
        size.is_none_or(|size| size <= FILE_LIMIT),
        "The version metadata lists a file that is too large"
    );
    Ok(())
}

impl Profile {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let profile: Self =
            serde_json::from_slice(bytes).context("The version metadata is not valid")?;
        plain_name("version", &profile.id)?;
        Ok(profile)
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    /// `None` for versions older than the declaration.
    pub fn java_major(&self) -> Option<u32> {
        Some(self.java_version.as_ref()?.major_version)
    }

    /// Whether this is a complete loader profile for one Minecraft version.
    /// Merging alone would start Minecraft without mods if the main class were
    /// missing.
    pub fn ensure_loader_for(&self, minecraft: &Self) -> Result<()> {
        let expected = &minecraft.id;
        match &self.inherits_from {
            Some(actual) if actual == expected => {}
            Some(actual) => bail!("{} is made for Minecraft {actual}, not {expected}", self.id),
            None => bail!("{} does not say which Minecraft it is made for", self.id),
        }
        ensure!(self.main_class.is_some(), "{} has no main class", self.id);
        Ok(())
    }

    /// Puts a mod loader on top of the Minecraft version it was made for. The
    /// loader chooses the main class and its libraries win over other versions
    /// of the same ones; Minecraft's identity, jar, assets, logging and Java
    /// stay. Loader arguments are added, except that the old single argument
    /// line replaces Minecraft's.
    pub fn merge(mut self, loader: Self) -> Result<Self> {
        if let Some(expected) = &loader.inherits_from {
            ensure!(
                *expected == self.id,
                "{} is made for Minecraft {expected}, not {}",
                loader.id,
                self.id
            );
        }
        self.main_class = loader.main_class.or(self.main_class);
        self.minecraft_arguments = loader.minecraft_arguments.or(self.minecraft_arguments);
        self.arguments.game.extend(loader.arguments.game);
        self.arguments.jvm.extend(loader.arguments.jvm);
        self.arguments
            .default_user_jvm
            .extend(loader.arguments.default_user_jvm);
        // Resolution keeps the first of each library, after applying rules.
        let minecraft = std::mem::replace(&mut self.libraries, loader.libraries);
        self.libraries.extend(minecraft);
        Ok(self)
    }

    /// Minecraft's own jar. Its file name is the version, because Forge's
    /// bootstrap recognises it by `${version_name}.jar`.
    pub fn client(&self) -> Result<Library> {
        let client = self
            .downloads
            .as_ref()
            .and_then(|downloads| downloads.client.as_ref())
            .context("The version metadata has no Minecraft client")?;
        published(&client.sha1, Some(client.size))?;
        Ok(Library {
            path: format!("com/mojang/minecraft/{0}/{0}.jar", self.id).into(),
            urls: vec![client.url.clone()],
            sha1: Some(client.sha1.clone()),
            size: Some(client.size),
        })
    }

    /// Mojang's names for the client's obfuscated code, which loaders need. The
    /// path is only a name; nothing at launch reads the file.
    pub fn client_mappings(&self) -> Result<Option<Library>> {
        let Some(mappings) = self
            .downloads
            .as_ref()
            .and_then(|downloads| downloads.client_mappings.as_ref())
        else {
            return Ok(None);
        };
        published(&mappings.sha1, Some(mappings.size))?;
        Ok(Some(Library {
            path: format!("com/mojang/minecraft/{0}/{0}-client-mappings.txt", self.id).into(),
            urls: vec![mappings.url.clone()],
            sha1: Some(mappings.sha1.clone()),
            size: Some(mappings.size),
        }))
    }

    pub fn requirements(&self, environment: Environment<'_>) -> Result<Requirements> {
        if environment.architecture != "x86_64" {
            bail!(
                "Mojang publishes Minecraft's Linux files only for x86_64 computers, and this one is {}",
                environment.architecture
            );
        }
        let asset_index = self
            .asset_index
            .clone()
            .context("The version metadata has no asset index")?;
        plain_name("asset index", &asset_index.id)?;
        published(&asset_index.sha1, Some(asset_index.size))?;
        let logging = match self.logging.as_ref().and_then(|l| l.client.as_ref()) {
            Some(client) => {
                plain_name("log configuration", &client.file.id)?;
                published(&client.file.sha1, Some(client.file.size))?;
                Some(LogConfiguration {
                    id: client.file.id.clone(),
                    argument: client.argument.clone(),
                    url: client.file.url.clone(),
                    sha1: client.file.sha1.clone(),
                    size: client.file.size,
                })
            }
            None => None,
        };
        let (libraries, natives) = self.resolve_libraries(environment)?;
        let game_arguments = match &self.minecraft_arguments {
            Some(line) => {
                let mut arguments: Vec<String> =
                    line.split_whitespace().map(str::to_owned).collect();
                // 1.6 introduced named arguments, including these two.
                if environment.custom_resolution && arguments.iter().any(|a| a == "--username") {
                    arguments.extend(
                        [
                            "--width",
                            "${resolution_width}",
                            "--height",
                            "${resolution_height}",
                        ]
                        .map(str::to_owned),
                    );
                }
                // Only a merged loader can add these to an old version.
                arguments.extend(environment.arguments(&self.arguments.game));
                arguments
            }
            None => environment.arguments(&self.arguments.game),
        };
        let mut jvm_arguments = environment.arguments(&self.arguments.jvm);
        if !jvm_arguments.iter().any(|a| a.contains("${classpath}")) {
            jvm_arguments.splice(
                0..0,
                [
                    "-Djava.library.path=${natives_directory}",
                    "-cp",
                    "${classpath}",
                ]
                .map(str::to_owned),
            );
        }
        Ok(Requirements {
            id: self.id.clone(),
            kind: self.kind.clone(),
            main_class: self
                .main_class
                .clone()
                .context("The version metadata has no main class")?,
            client: self.client()?,
            asset_index,
            logging,
            libraries,
            natives,
            jvm_arguments,
            default_user_jvm_arguments: environment.arguments(&self.arguments.default_user_jvm),
            game_arguments,
        })
    }

    fn resolve_libraries(
        &self,
        environment: Environment<'_>,
    ) -> Result<(Vec<Library>, Vec<NativeLibrary>)> {
        let mut seen = BTreeSet::new();
        let mut libraries = Vec::new();
        let mut natives = Vec::new();
        for entry in self
            .libraries
            .iter()
            .filter(|entry| environment.allows(&entry.rules))
        {
            let coordinate = Coordinate::parse(&entry.name)?;
            let mut native_coordinate = coordinate.clone();
            if let Some(classifier) = entry.natives.get("linux") {
                let classifier = classifier.replace("${arch}", "64");
                native_coordinate.classifier = Some(classifier.clone());
                let artifact = entry
                    .downloads
                    .as_ref()
                    .and_then(|downloads| downloads.classifiers.get(&classifier));
                if artifact.is_some() || entry.downloads.is_none() {
                    let library = entry.library(&native_coordinate, artifact)?;
                    if seen.insert(native_coordinate.identity()) {
                        natives.push(NativeLibrary {
                            library,
                            exclude: entry.extract.exclude.clone(),
                        });
                    }
                }
            }
            let artifact = entry.downloads.as_ref().and_then(|d| d.artifact.as_ref());
            // Some entries only carry shared libraries.
            let has_jar =
                artifact.is_some() || entry.downloads.is_none() && entry.natives.is_empty();
            if has_jar && seen.insert(coordinate.identity()) {
                libraries.push(entry.library(&coordinate, artifact)?);
            }
        }
        Ok((libraries, natives))
    }
}
impl LibraryEntry {
    fn library(
        &self,
        coordinate: &Coordinate,
        artifact: Option<&ArtifactEntry>,
    ) -> Result<Library> {
        let Some(artifact) = artifact else {
            if let Some(sha1) = &self.sha1 {
                published(sha1, self.size)?;
            }
            let repository = self.url.as_deref().unwrap_or(MOJANG_LIBRARIES);
            return Ok(Library {
                path: coordinate.path().into(),
                urls: std::iter::once(repository)
                    .chain(self.mirrors.iter().map(String::as_str))
                    .map(|base| format!("{}/{}", base.trim_end_matches('/'), coordinate.path()))
                    .collect(),
                sha1: self.sha1.clone(),
                size: self.size,
            });
        };
        let path = artifact.path.clone().unwrap_or_else(|| coordinate.path());
        crate::projection::validate_destination(&path)?;
        let sha1 = Some(artifact.sha1.clone()).filter(|sha1| !sha1.is_empty());
        if let Some(sha1) = &sha1 {
            published(sha1, artifact.size)?;
        }
        Ok(Library {
            path: path.into(),
            urls: Some(artifact.url.clone())
                .filter(|url| !url.is_empty())
                .into_iter()
                .collect(),
            sha1,
            size: artifact.size,
        })
    }
}

#[cfg(test)]
#[path = "minecraft_profile_tests.rs"]
mod tests;
