//! Bounded, data-only Minecraft mod inspection. Payloads are never executed.
use crate::minecraft_instance::{Loader, MinecraftInstance};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{Cursor, Read, Seek},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

mod legacy_forge;
pub use legacy_forge::LegacyForgeInfo;

const METADATA_LIMIT: u64 = 2 * 1024 * 1024;
pub const JAR_LIMIT: u64 = 512 * 1024 * 1024;
const NESTED_LIMIT: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Dependency {
    pub id: String,
    pub range: Value,
    pub kind: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModMetadata {
    pub id: String,
    pub name: String,
    pub version: String,
    pub loader: Loader,
    pub dependencies: Vec<Dependency>,
    pub provides: Vec<String>,
    #[serde(default)]
    pub bundled: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provided_versions: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_forge: Option<LegacyForgeInfo>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Jar {
    pub path: PathBuf,
    pub filename: String,
    pub enabled: bool,
    pub mods: Vec<ModMetadata>,
    pub issues: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DependencyIssue {
    pub owner: String,
    pub dependency: String,
    pub requirement: String,
    pub installed: String,
    pub severity: String,
    pub detail: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Inventory {
    pub jars: Vec<Jar>,
    pub issues: Vec<DependencyIssue>,
}

pub fn plain_file(path: &Path, limit: u64) -> Result<File> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > limit {
        bail!("Expected a bounded regular file: {}", path.display());
    }
    Ok(file)
}
fn zip_bytes<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    name: &str,
    limit: u64,
) -> Result<Option<Vec<u8>>> {
    let mut file = match zip.by_name(name) {
        Ok(file) => file,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if file.size() > limit {
        bail!("Archive entry exceeds inspection limit: {name}");
    }
    let mut bytes = Vec::new();
    (&mut file).take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        bail!("Archive entry grew beyond inspection limit");
    }
    Ok(Some(bytes))
}
/// Fabric Loader accepts line breaks and other control characters inside
/// strings, and published mods rely on it.
fn lenient_json(bytes: &[u8]) -> Result<Value> {
    let strict = match serde_json::from_slice(bytes) {
        Ok(value) => return Ok(value),
        Err(error) => error,
    };
    let mut repaired = Vec::with_capacity(bytes.len() + 64);
    let (mut inside, mut escaped) = (false, false);
    for &byte in bytes {
        match byte {
            b'"' if !escaped => inside = !inside,
            0..0x20 if inside => {
                // A backslash before it is already written.
                repaired.extend_from_slice(if escaped {
                    b"n".as_slice()
                } else {
                    b"\\n".as_slice()
                });
                escaped = false;
                continue;
            }
            _ => {}
        }
        escaped = inside && !escaped && byte == b'\\';
        repaired.push(byte);
    }
    serde_json::from_slice(&repaired).map_err(|_| strict.into())
}
fn text(value: &Value, key: &str) -> Result<String> {
    let value = value
        .get(key)
        .and_then(Value::as_str)
        .context(format!("Missing metadata field {key}"))?;
    if value.is_empty() || value.len() > 1024 || value.chars().any(char::is_control) {
        bail!("Invalid metadata field {key}");
    }
    Ok(value.into())
}
fn dependency_map(value: &Value, key: &str, kind: &str, out: &mut Vec<Dependency>) {
    if let Some(map) = value.get(key).and_then(Value::as_object) {
        out.extend(map.iter().map(|(id, range)| Dependency {
            id: id.clone(),
            range: range.clone(),
            kind: kind.into(),
        }));
    }
}
pub fn inspect_jar(path: &Path) -> Result<Vec<ModMetadata>> {
    inspect_jar_for_loader(path, None)
}

pub fn inspect_jar_for_loader(path: &Path, loader: Option<Loader>) -> Result<Vec<ModMetadata>> {
    inspect_zip(plain_file(path, JAR_LIMIT)?, 0, &mut 0, loader)
}
fn inspect_zip<R: Read + Seek>(
    reader: R,
    depth: usize,
    budget: &mut u64,
    loader: Option<Loader>,
) -> Result<Vec<ModMetadata>> {
    if depth > 4 {
        bail!("Nested jar depth exceeds inspection limit");
    }
    let mut zip = zip::ZipArchive::new(reader)?;
    if zip.len() > 100_000 {
        bail!("Too many jar entries");
    }
    let mut names = std::collections::BTreeSet::new();
    for index in 0..zip.len() {
        let entry = zip.by_index(index)?;
        let name = entry.name().context("decode jar entry name")?.into_owned();
        if !names.insert(name.clone()) {
            bail!("Duplicate archive entry {name}");
        }
    }
    let manifest = zip_bytes(&mut zip, "META-INF/MANIFEST.MF", METADATA_LIMIT)?
        .and_then(|b| String::from_utf8(b).ok())
        .unwrap_or_default();
    let mut manifest_fields: BTreeMap<String, String> = BTreeMap::new();
    let mut previous = String::new();
    for line in manifest.lines() {
        if let Some(continuation) = line.strip_prefix(' ') {
            if let Some(value) = manifest_fields.get_mut(&previous) {
                value.push_str(continuation);
            }
        } else if let Some((key, value)) = line.split_once(": ") {
            previous = key.to_owned();
            manifest_fields.insert(previous.clone(), value.to_owned());
        }
    }
    let mut out = Vec::new();
    let mut nested = Vec::new();
    // Multi-loader JARs may contain several descriptors. Read the active
    // loader's view rather than whichever format happens to be checked first.
    let fallback = [
        "quilt.mod.json",
        "fabric.mod.json",
        "META-INF/neoforge.mods.toml",
        "META-INF/mods.toml",
    ];
    let preferred: &[&str] = match loader {
        Some(Loader::NeoForge) => &["META-INF/neoforge.mods.toml"],
        Some(Loader::Forge) => &["META-INF/mods.toml"],
        Some(Loader::Fabric) => &["fabric.mod.json"],
        Some(Loader::Quilt) => &["quilt.mod.json", "fabric.mod.json"],
        None => &[],
    };
    let selected = preferred
        .iter()
        .chain(fallback.iter())
        .find(|name| names.contains(**name))
        .copied();
    if selected == Some("quilt.mod.json") {
        let bytes = zip_bytes(&mut zip, "quilt.mod.json", METADATA_LIMIT)?
            .context("Missing selected Quilt descriptor")?;
        let value: Value = serde_json::from_slice(&bytes)?;
        let q = &value["quilt_loader"];
        let mut dependencies = Vec::new();
        for (key, kind) in [("depends", "required"), ("breaks", "incompatible")] {
            if let Some(items) = q[key].as_array() {
                for item in items {
                    if item.get("unless").is_some()
                        || item.get("any").is_some()
                        || item.get("all").is_some()
                    {
                        bail!("Complex Quilt dependency requires review");
                    }
                    dependencies.push(Dependency {
                        id: text(item, "id")?,
                        range: item
                            .get("versions")
                            .cloned()
                            .unwrap_or(Value::String("*".into())),
                        kind: if item["optional"] == true {
                            "optional"
                        } else {
                            kind
                        }
                        .into(),
                    });
                }
            }
        }
        let provides = q["provides"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|v| v.as_str().or_else(|| v["id"].as_str()).map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        out.push(ModMetadata {
            id: text(q, "id")?,
            name: q["metadata"]["name"]
                .as_str()
                .unwrap_or(q["id"].as_str().unwrap_or(""))
                .into(),
            version: text(q, "version")?,
            loader: Loader::Quilt,
            dependencies,
            provides,
            bundled: depth > 0,
            provided_versions: BTreeMap::new(),
            legacy_forge: None,
        });
        if let Some(items) = q["jars"].as_array() {
            nested.extend(items.iter().filter_map(Value::as_str).map(String::from));
        }
    } else if selected == Some("fabric.mod.json") {
        let bytes = zip_bytes(&mut zip, "fabric.mod.json", METADATA_LIMIT)?
            .context("Missing selected Fabric descriptor")?;
        let value = lenient_json(&bytes)?;
        let mut dependencies = Vec::new();
        for (key, kind) in [
            ("depends", "required"),
            ("recommends", "optional"),
            ("suggests", "optional"),
            ("breaks", "incompatible"),
            ("conflicts", "discouraged"),
        ] {
            dependency_map(&value, key, kind, &mut dependencies);
        }
        let provides = value["provides"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        out.push(ModMetadata {
            id: text(&value, "id")?,
            name: value["name"]
                .as_str()
                .unwrap_or(value["id"].as_str().unwrap_or(""))
                .into(),
            version: text(&value, "version")?,
            loader: Loader::Fabric,
            dependencies,
            provides,
            bundled: depth > 0,
            provided_versions: BTreeMap::new(),
            legacy_forge: None,
        });
        if let Some(items) = value["jars"].as_array() {
            nested.extend(
                items
                    .iter()
                    .filter_map(|v| v["file"].as_str())
                    .map(String::from),
            );
        }
    } else {
        let neo = selected == Some("META-INF/neoforge.mods.toml");
        let filename = if neo {
            "META-INF/neoforge.mods.toml"
        } else {
            "META-INF/mods.toml"
        };
        if let Some(bytes) = zip_bytes(&mut zip, filename, METADATA_LIMIT)? {
            let parsed: toml::Value = toml::from_str(std::str::from_utf8(&bytes)?)?;
            let value = serde_json::to_value(parsed)?;
            for item in value["mods"].as_array().context("Missing mods table")? {
                let id = text(item, "modId")?;
                let mut version = text(item, "version")?;
                if version == "${file.jarVersion}" {
                    version = manifest_fields
                        .get("Implementation-Version")
                        .map(String::as_str)
                        .unwrap_or("unresolved")
                        .trim()
                        .into();
                }
                let mut dependencies = Vec::new();
                if let Some(items) = value["dependencies"][&id].as_array() {
                    for dependency in items {
                        if dependency["side"] == "SERVER" {
                            continue;
                        }
                        dependencies.push(Dependency {
                            id: text(dependency, "modId")?,
                            range: dependency
                                .get("versionRange")
                                .cloned()
                                .unwrap_or(Value::String("*".into())),
                            kind: dependency["type"]
                                .as_str()
                                .unwrap_or(if dependency["mandatory"] == false {
                                    "optional"
                                } else {
                                    "required"
                                })
                                .into(),
                        });
                    }
                }
                out.push(ModMetadata {
                    id,
                    name: item["displayName"].as_str().unwrap_or("").into(),
                    version,
                    loader: if neo { Loader::NeoForge } else { Loader::Forge },
                    dependencies,
                    provides: vec![],
                    bundled: depth > 0,
                    provided_versions: BTreeMap::new(),
                    legacy_forge: None,
                });
            }
        }
    }
    // Pre-1.13 Forge only exists for Forge (or unknown-loader) inspection;
    // modern NeoForge/Fabric/Quilt libraries are never legacy @Mod jars.
    if selected.is_none() && matches!(loader, None | Some(Loader::Forge)) {
        out.extend(legacy_forge::inspect(
            &mut zip,
            &names,
            &manifest_fields,
            depth,
            budget,
        )?);
    }
    // Forge/NeoForge can package their mod inside a descriptor-less outer JAR
    // (Connector uses this). Follow its declared Jar-in-Jar metadata too.
    if !matches!(loader, Some(Loader::Fabric | Loader::Quilt))
        && let Some(bytes) = zip_bytes(&mut zip, "META-INF/jarjar/metadata.json", METADATA_LIMIT)?
    {
        let value: Value = serde_json::from_slice(&bytes)?;
        if let Some(items) = value["jars"].as_array() {
            nested.extend(
                items
                    .iter()
                    .filter_map(|v| v["path"].as_str())
                    .map(String::from),
            );
        }
    }
    for name in nested {
        crate::projection::validate_destination(&name)?;
        let bytes =
            zip_bytes(&mut zip, &name, NESTED_LIMIT)?.context("Declared nested jar is missing")?;
        *budget += bytes.len() as u64;
        if *budget > NESTED_LIMIT {
            bail!("Nested jar budget exceeded");
        }
        out.extend(inspect_zip(Cursor::new(bytes), depth + 1, budget, loader)?);
    }
    // Connector declares its embedded Fabric Loader version in its outer
    // manifest even though the NeoForge mod descriptor is inside a nested JAR.
    if let Some(version) = manifest_fields
        .get("Fabric-Loader-Version")
        .filter(|v| !v.is_empty() && v.len() <= 256 && !v.chars().any(char::is_whitespace))
    {
        for module in out
            .iter_mut()
            .filter(|m| m.id == "connector" && m.loader == Loader::NeoForge)
        {
            module
                .provided_versions
                .insert("fabricloader".into(), version.clone());
        }
    }
    if out.is_empty() && depth == 0 {
        // Libraries and services of the loader itself, such as the one that
        // starts Essential, declare no mod.
        let service = matches!(
            manifest_fields.get("FMLModType").map(String::as_str),
            Some("LIBRARY" | "GAMELIBRARY" | "LANGPROVIDER")
        ) || names.iter().any(|name| {
            name.strip_prefix("META-INF/services/").is_some_and(|api| {
                api.starts_with("cpw.mods.modlauncher.api.")
                    || api.starts_with("net.minecraftforge.forgespi.")
                    || api.starts_with("net.neoforged.neoforgespi.")
            })
        });
        if service && matches!(loader, Some(Loader::Forge | Loader::NeoForge)) {
            return Ok(out);
        }
        if names.contains("plugin.yml") || names.contains("paper-plugin.yml") {
            bail!("Server plugin descriptor found; this archive is not a supported client mod");
        }
        bail!("No supported loader metadata in jar");
    }
    if out.len() > 4096 {
        bail!("Too many declared mods");
    }
    Ok(out)
}

pub fn inventory(instance: &MinecraftInstance) -> Result<Inventory> {
    let root = instance
        .game_directory
        .as_ref()
        .context("Instance game directory is missing")?
        .join("mods");
    let mut inventory = Inventory::default();
    if !root.try_exists()? {
        return Ok(inventory);
    }
    if root.symlink_metadata()?.file_type().is_symlink() || !root.is_dir() {
        bail!("mods must be a plain directory");
    }
    let mut entries = fs::read_dir(root)?
        .take(4097)
        .collect::<std::io::Result<Vec<_>>>()?;
    if entries.len() > 4096 {
        bail!("Too many mod files");
    }
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let filename = entry.file_name().to_string_lossy().to_string();
        if !filename.ends_with(".jar") && !filename.ends_with(".jar.disabled") {
            continue;
        }
        let result =
            inspect_jar_for_loader(&entry.path(), instance.loader.as_ref().map(|l| l.kind));
        let (mods, issues) = match result {
            Ok(mods) => (mods, vec![]),
            Err(error) => (vec![], vec![format!("{error:#}")]),
        };
        inventory.jars.push(Jar {
            path: entry.path(),
            enabled: filename.ends_with(".jar"),
            filename,
            mods,
            issues,
        });
    }
    inventory.issues = check_dependencies(instance, &inventory.jars);
    Ok(inventory)
}

fn numeric(value: &str) -> Option<Vec<u64>> {
    let value = value.split('+').next()?;
    if value.contains('-') {
        return None;
    }
    value.split('.').map(|v| v.parse().ok()).collect()
}
fn compare(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    type QualifiedVersion = (Vec<u64>, Option<(u8, Vec<u64>)>);
    fn qualified(value: &str) -> Option<QualifiedVersion> {
        let value = value.split('+').next()?;
        let (base, qualifier) = value
            .split_once('-')
            .map_or((value, None), |(base, q)| (base, Some(q)));
        let base = numeric(base)?;
        let qualifier = match qualifier {
            None => None,
            // "1.2-" is Fabric's way to include every pre-release of 1.2.
            Some("") => Some((0, vec![])),
            Some(q) => {
                let (rank, suffix) = [("alpha", 0), ("beta", 1), ("rc", 2), ("snapshot", 3)]
                    .into_iter()
                    .find_map(|(prefix, rank)| {
                        q.strip_prefix(prefix).map(|suffix| (rank, suffix))
                    })?;
                let suffix = suffix.trim_start_matches(['.', '-']);
                let numbers = if suffix.is_empty() {
                    vec![0]
                } else {
                    suffix
                        .split(['.', '-'])
                        .map(|v| v.parse().ok())
                        .collect::<Option<Vec<u64>>>()?
                };
                Some((rank, numbers))
            }
        };
        Some((base, qualifier))
    }
    let ((mut a, a_qualifier), (mut b, b_qualifier)) = (qualified(a)?, qualified(b)?);
    let len = a.len().max(b.len());
    a.resize(len, 0);
    b.resize(len, 0);
    let base = a.cmp(&b);
    Some(if !base.is_eq() {
        base
    } else {
        match (a_qualifier, b_qualifier) {
            (None, None) => std::cmp::Ordering::Equal,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (Some(_), None) => std::cmp::Ordering::Less,
            (Some(a), Some(b)) => a.cmp(&b),
        }
    })
}
/// A release compared with any version that `target` may name. Whatever stands
/// behind its hyphen is a pre-release, which comes before the release.
fn compare_release(release: &str, target: &str) -> Option<std::cmp::Ordering> {
    let base = target.split_once('-').map_or(target, |(base, _)| base);
    let (mut a, mut b) = (numeric(release)?, numeric(base)?);
    let len = a.len().max(b.len());
    a.resize(len, 0);
    b.resize(len, 0);
    Some(if base == target {
        a.cmp(&b)
    } else {
        a.cmp(&b).then(std::cmp::Ordering::Greater)
    })
}
/// Unsupported/snapshot ordering stays unknown; it is never guessed as semver.
pub fn matches_range(version: &str, range: &Value) -> Option<bool> {
    matches_using(version, range, &compare)
}
fn matches_using(
    version: &str,
    range: &Value,
    order: &dyn Fn(&str, &str) -> Option<std::cmp::Ordering>,
) -> Option<bool> {
    if let Some(items) = range.as_array() {
        return any_ranges(version, items, order);
    }
    if let Some(items) = range.get("any").and_then(Value::as_array) {
        return any_ranges(version, items, order);
    }
    if let Some(items) = range.get("all").and_then(Value::as_array) {
        let results = items
            .iter()
            .map(|r| matches_using(version, r, order))
            .collect::<Vec<_>>();
        return if results.contains(&Some(false)) {
            Some(false)
        } else if results.contains(&None) {
            None
        } else {
            Some(true)
        };
    }
    let range = range.as_str()?.trim();
    if range == "*" || range.is_empty() {
        return Some(true);
    }
    if range.contains("||") {
        return any_ranges(
            version,
            &range
                .split("||")
                .map(|s| Value::String(s.trim().into()))
                .collect::<Vec<_>>(),
            order,
        );
    }
    if range.starts_with(['[', '(']) {
        let closing = range.find([']', ')'])?;
        if closing + 1 < range.len() {
            let rest = range[closing + 1..].strip_prefix(',')?.trim();
            if rest.is_empty() {
                return None;
            }
            return any_ranges(
                version,
                &[
                    Value::String(range[..=closing].into()),
                    Value::String(rest.into()),
                ],
                order,
            );
        }
        if !range.ends_with([']', ')']) {
            return None;
        }
        let inner = &range[1..range.len() - 1];
        if let Some((low, high)) = inner.split_once(',') {
            if high.contains(',') || high.contains(['[', ']', '(', ')']) {
                return None;
            }
            let low = low.trim();
            let high = high.trim();
            let lower = low.is_empty()
                || low == "*"
                || match order(version, low)? {
                    std::cmp::Ordering::Greater => true,
                    std::cmp::Ordering::Equal => range.starts_with('['),
                    _ => false,
                };
            let upper = high.is_empty()
                || high == "*"
                || match order(version, high)? {
                    std::cmp::Ordering::Less => true,
                    std::cmp::Ordering::Equal => range.ends_with(']'),
                    _ => false,
                };
            return Some(lower && upper);
        }
        return Some(version == inner);
    }
    let parts = range.split_whitespace().collect::<Vec<_>>();
    if parts.len() > 1 {
        let r = parts
            .iter()
            .map(|s| matches_using(version, &Value::String((*s).into()), order))
            .collect::<Vec<_>>();
        return if r.contains(&Some(false)) {
            Some(false)
        } else if r.contains(&None) {
            None
        } else {
            Some(true)
        };
    }
    for op in [">=", "<=", ">", "<", "=", "^", "~"] {
        if let Some(target) = range.strip_prefix(op) {
            let order = order(version, target)?;
            return Some(match op {
                ">=" => !order.is_lt(),
                "<=" => !order.is_gt(),
                ">" => order.is_gt(),
                "<" => order.is_lt(),
                "=" => order.is_eq(),
                "^" | "~" => {
                    let mut upper = numeric(target.strip_suffix('-').unwrap_or(target))?;
                    let index = if op == "~" {
                        usize::from(upper.len() > 1)
                    } else {
                        upper
                            .iter()
                            .position(|v| *v != 0)
                            .unwrap_or(upper.len().saturating_sub(1))
                    };
                    upper[index] = upper[index].checked_add(1)?;
                    for x in upper.iter_mut().skip(index + 1) {
                        *x = 0;
                    }
                    !order.is_lt()
                        && compare(
                            version,
                            &upper
                                .iter()
                                .map(ToString::to_string)
                                .collect::<Vec<_>>()
                                .join("."),
                        )?
                        .is_lt()
                }
                _ => unreachable!(),
            });
        }
    }
    if range.split('.').any(|v| matches!(v, "*" | "x" | "X")) {
        let version = numeric(version)?;
        for (i, v) in range.split('.').enumerate() {
            if matches!(v, "*" | "x" | "X") {
                return Some(true);
            }
            if version.get(i).copied().unwrap_or(0) != v.parse::<u64>().ok()? {
                return Some(false);
            }
        }
        return Some(true);
    }
    Some(version == range)
}
fn any_ranges(
    version: &str,
    items: &[Value],
    order: &dyn Fn(&str, &str) -> Option<std::cmp::Ordering>,
) -> Option<bool> {
    let results = items
        .iter()
        .map(|r| matches_using(version, r, order))
        .collect::<Vec<_>>();
    if results.contains(&Some(true)) {
        Some(true)
    } else if results.contains(&None) {
        None
    } else {
        Some(false)
    }
}

pub fn check_dependencies(instance: &MinecraftInstance, jars: &[Jar]) -> Vec<DependencyIssue> {
    check_dependencies_with_versions(instance, jars, &BTreeMap::new(), None)
}
/// Mojang's manifest is published newest first. No snapshot/pre-release is
/// interpreted as semantic versioning. Missing catalog entries remain unknown.
pub fn version_catalog(bytes: &[u8]) -> Result<BTreeMap<String, usize>> {
    let value: Value = serde_json::from_slice(bytes)?;
    let items = value["versions"]
        .as_array()
        .context("Missing Mojang versions")?;
    if items.len() > 16384 {
        bail!("Version catalog is too large");
    }
    let mut out = BTreeMap::new();
    for (index, item) in items.iter().enumerate() {
        let id = text(item, "id")?;
        if out.insert(id, index).is_some() {
            bail!("Duplicate Mojang version");
        }
    }
    Ok(out)
}
/// `java` is the major version the instance will run on, where that is known.
pub fn check_dependencies_with_versions(
    instance: &MinecraftInstance,
    jars: &[Jar],
    versions: &BTreeMap<String, usize>,
    java: Option<u32>,
) -> Vec<DependencyIssue> {
    let owner = instance.origin().owner();
    let java_unchecked = format!("Java version is managed by {owner} and has not been checked");
    let mut out = Vec::new();
    let mut providers: BTreeMap<String, Vec<(String, String, bool)>> = BTreeMap::new();
    providers.insert(
        "minecraft".into(),
        vec![(instance.minecraft_version.clone(), owner.into(), false)],
    );
    if let Some(java) = java {
        providers.insert("java".into(), vec![(java.to_string(), owner.into(), false)]);
    }
    if let Some(loader) = &instance.loader {
        let id = match loader.kind {
            Loader::Fabric => "fabricloader",
            Loader::Forge => "forge",
            Loader::NeoForge => "neoforge",
            Loader::Quilt => "quilt_loader",
        };
        providers.insert(
            id.into(),
            vec![(loader.version.clone(), owner.into(), false)],
        );
    }
    if instance
        .loader
        .as_ref()
        .is_some_and(|l| l.kind == Loader::Forge)
        && instance
            .minecraft_version
            .strip_prefix("1.")
            .and_then(|rest| rest.split('.').next())
            .and_then(|v| v.parse::<u32>().ok())
            .is_some_and(|v| v < 13)
    {
        // FML and MCP are supplied by legacy Forge, but their independent
        // versions are not declared by the instance's loader component.
        for id in ["fml", "mcp"] {
            providers.insert(
                id.into(),
                vec![("unresolved".into(), format!("{owner} / Forge"), false)],
            );
        }
    }
    let on_quilt = instance
        .loader
        .as_ref()
        .is_some_and(|l| l.kind == Loader::Quilt);
    let enabled: Vec<_> = jars
        .iter()
        .filter(|j| j.enabled && j.issues.is_empty())
        .flat_map(|jar| &jar.mods)
        .collect();
    let neo_version = instance
        .loader
        .as_ref()
        .filter(|l| l.kind == Loader::NeoForge);
    let bridge_module = |id: &str| {
        enabled
            .iter()
            .find(|m| {
                m.id == id
                    && m.loader == Loader::NeoForge
                    && m.dependencies
                        .iter()
                        .filter(|d| d.kind == "required")
                        .all(|d| {
                            let version = match d.id.as_str() {
                                "minecraft" => Some(instance.minecraft_version.as_str()),
                                "neoforge" => neo_version.map(|l| l.version.as_str()),
                                _ => return true,
                            };
                            version.is_some_and(|version| {
                                matches_range(version, &d.range) == Some(true)
                            })
                        })
            })
            .copied()
    };
    let connector = bridge_module("connector");
    let bridge = neo_version.is_some()
        && connector.is_some()
        && bridge_module("forgified_fabric_api").is_some();
    if bridge && enabled.iter().any(|m| m.loader == Loader::Fabric) {
        out.push(DependencyIssue {
            owner: "connector".into(),
            dependency: "Fabric compatibility".into(),
            requirement: "Connector and Forgified Fabric API".into(),
            installed: connector.unwrap().version.clone(),
            severity: "warning".into(),
            detail: "Fabric mods use Connector; runtime compatibility has not been verified".into(),
        });
    }
    for jar in jars.iter().filter(|jar| jar.enabled) {
        for issue in &jar.issues {
            out.push(DependencyIssue {
                owner: jar.filename.clone(),
                dependency: "metadata".into(),
                requirement: String::new(),
                installed: String::new(),
                severity: "blocker".into(),
                detail: issue.clone(),
            });
        }
        for m in &jar.mods {
            if let Some(legacy) = &m.legacy_forge {
                for detail in &legacy.warnings {
                    out.push(DependencyIssue {
                        owner: if matches!(legacy.kind.as_str(), "coremod" | "tweaker") {
                            m.name.clone()
                        } else {
                            m.id.clone()
                        },
                        dependency: "legacy Forge inspection".into(),
                        requirement: String::new(),
                        installed: String::new(),
                        severity: "warning".into(),
                        detail: detail.clone(),
                    });
                }
            }
            let fits = instance.loader.as_ref().is_some_and(|l| {
                l.kind == m.loader
                    || (l.kind == Loader::Quilt && m.loader == Loader::Fabric)
                    || (bridge && m.loader == Loader::Fabric)
            });
            if !fits {
                out.push(DependencyIssue {
                    owner: m.id.clone(),
                    dependency: "loader".into(),
                    requirement: format!("{:?}", m.loader),
                    installed: instance
                        .loader
                        .as_ref()
                        .map(|l| format!("{:?}", l.kind))
                        .unwrap_or("Vanilla".into()),
                    severity: "blocker".into(),
                    detail: "Mod targets a different loader".into(),
                });
            }
            for id in std::iter::once(&m.id)
                .chain(m.provides.iter())
                .collect::<std::collections::BTreeSet<_>>()
            {
                providers.entry(id.clone()).or_default().push((
                    if m.legacy_forge
                        .as_ref()
                        .is_some_and(|l| l.kind == "metadata_only")
                    {
                        "unresolved".into()
                    } else {
                        m.version.clone()
                    },
                    jar.filename.clone(),
                    m.bundled,
                ));
            }
            if bridge
                && m.id == "connector"
                && m.loader == Loader::NeoForge
                && let Some(version) = m.provided_versions.get("fabricloader")
            {
                providers.entry("fabricloader".into()).or_default().push((
                    version.clone(),
                    jar.filename.clone(),
                    true,
                ));
            }
        }
    }
    for (id, items) in &providers {
        // Shared Jar-in-Jar libraries are selected by the real loader. Two
        // separately installed top-level mods still constitute a duplicate.
        if items.iter().filter(|(_, _, bundled)| !bundled).count() > 1 {
            out.push(DependencyIssue {
                owner: items
                    .iter()
                    .map(|(_, file, _)| file.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
                dependency: id.clone(),
                requirement: "one provider".into(),
                installed: items.len().to_string(),
                severity: "blocker".into(),
                detail: "Duplicate mod ID".into(),
            });
        }
    }
    for m in jars.iter().filter(|j| j.enabled).flat_map(|j| &j.mods) {
        for d in &m.dependencies {
            let candidates = providers.get(&d.id).or_else(|| {
                // Connector normalizes Fabric IDs for the Java module system.
                (bridge && m.loader == Loader::Fabric)
                    .then(|| providers.get(&d.id.replace('-', "_")))
                    .flatten()
            });
            let installed = candidates
                .and_then(|p| p.first())
                .map(|(version, _, _)| version.as_str());
            // (Neo)Forge uses Maven ranges: a bare version such as "21.1.215"
            // is only a recommended version and accepts any installed version.
            let soft = matches!(m.loader, Loader::Forge | Loader::NeoForge)
                && d.range.as_str().is_some_and(|r| {
                    let r = r.trim();
                    !r.is_empty() && r != "*" && !r.starts_with(['[', '('])
                });
            let test_version = |version: &str| {
                if soft {
                    Some(true)
                } else if d.id == "minecraft" {
                    matches_using(version, &d.range, &|a, b| {
                        if let (Some(a), Some(b)) = (versions.get(a), versions.get(b)) {
                            Some(b.cmp(a))
                        } else {
                            compare_release(a, b)
                        }
                    })
                } else {
                    matches_range(version, &d.range)
                }
            };
            let results = candidates
                .map(|items| {
                    items
                        .iter()
                        .map(|(v, _, _)| test_version(v))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let result = if !results.is_empty() && results.iter().all(|r| *r == Some(true)) {
                Some(true)
            } else if !results.is_empty() && results.iter().all(|r| *r == Some(false)) {
                Some(false)
            } else {
                None
            };
            let conflict = matches!(d.kind.as_str(), "incompatible" | "discouraged");
            let (severity, detail) = if conflict {
                if installed.is_none() || result == Some(false) {
                    continue;
                }
                // The loader makes the final decision when the game starts.
                let certain = results.contains(&Some(true));
                (
                    if d.kind == "incompatible" && certain {
                        "blocker"
                    } else {
                        "warning"
                    },
                    if certain {
                        "Conflicting mod is present"
                    } else {
                        "Possibly conflicting mod is present; its version cannot be compared"
                    },
                )
            } else if installed.is_none() {
                if d.kind != "required" {
                    continue;
                }
                if d.id == "java" {
                    ("warning", java_unchecked.as_str())
                } else if on_quilt && d.id == "fabricloader" {
                    (
                        "warning",
                        "Quilt provides its own version of Fabric Loader, which has not been checked",
                    )
                } else {
                    ("blocker", "Required dependency is missing or disabled")
                }
            } else if result == Some(true) {
                continue;
            } else {
                (
                    "warning",
                    if result.is_none() && candidates.is_some_and(|items| items.len() > 1) {
                        "Bundled dependency version selection requires loader review"
                    } else if result.is_none() {
                        "Version range requires review"
                    } else {
                        "Installed version does not match the declared range"
                    },
                )
            };
            out.push(DependencyIssue {
                owner: m.id.clone(),
                dependency: d.id.clone(),
                requirement: d.range.to_string(),
                installed: installed.unwrap_or("").into(),
                severity: severity.into(),
                detail: detail.into(),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;
    fn jar(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }
    fn parse(entries: &[(&str, Vec<u8>)]) -> Result<Vec<ModMetadata>> {
        inspect_zip(Cursor::new(jar(entries)), 0, &mut 0, None)
    }
    fn parse_for(entries: &[(&str, Vec<u8>)], loader: Loader) -> Result<Vec<ModMetadata>> {
        inspect_zip(Cursor::new(jar(entries)), 0, &mut 0, Some(loader))
    }
    fn neo_descriptor(id: &str) -> Vec<u8> {
        format!("modLoader='javafml'\nloaderVersion='[4,)'\n[[mods]]\nmodId='{id}'\nversion='1.0'\ndisplayName='{id}'\n").into_bytes()
    }
    fn fixture_jar(filename: &str, mods: Vec<ModMetadata>) -> Jar {
        Jar {
            path: filename.into(),
            filename: filename.into(),
            enabled: true,
            mods,
            issues: vec![],
        }
    }
    fn fabric(id: &str, depends: Value) -> Vec<u8> {
        serde_json::to_vec(
            &json!({"schemaVersion":1,"id":id,"name":id,"version":"1.2.3","depends":depends}),
        )
        .unwrap()
    }
    pub(super) fn instance() -> MinecraftInstance {
        MinecraftInstance {
            game_id: "prism:test".parse().unwrap(),
            instance_id: "test".into(),
            name: "Test".into(),
            uuid: None,
            instance_directory: "/instances/test".into(),
            game_directory: Some("/instances/test/minecraft".into()),
            minecraft_version: "1.21.1".into(),
            loader: Some(crate::minecraft_instance::ModLoader {
                kind: Loader::Fabric,
                version: "0.16.0".into(),
            }),
            java_override: None,
            last_played: 0,
            unclassified: false,
            warnings: vec![],
        }
    }
    #[test]
    fn reads_all_four_loaders_and_forge_manifest_versions() {
        assert_eq!(
            parse(&[(
                "fabric.mod.json",
                fabric("fabric-test", json!({"minecraft":">=1.21"}))
            )])
            .unwrap()[0]
                .loader,
            Loader::Fabric
        );
        let quilt = json!({"quilt_loader":{"id":"quilt-test","version":"1.0","metadata":{"name":"Quilt"},"depends":[{"id":"minecraft","versions":{"all":[">=1.20","<1.22"]}}]}});
        assert_eq!(
            parse(&[("quilt.mod.json", serde_json::to_vec(&quilt).unwrap())]).unwrap()[0].loader,
            Loader::Quilt
        );
        for (file, loader) in [
            ("META-INF/mods.toml", Loader::Forge),
            ("META-INF/neoforge.mods.toml", Loader::NeoForge),
        ] {
            let toml=b"modLoader='javafml'\nloaderVersion='[4,)'\n[[mods]]\nmodId='example'\nversion='${file.jarVersion}'\ndisplayName='Example'\n[[dependencies.example]]\nmodId='minecraft'\nmandatory=true\nversionRange='[1.21,1.22)'\nside='BOTH'\n".to_vec();
            let result = parse(&[
                (file, toml),
                (
                    "META-INF/MANIFEST.MF",
                    b"Manifest-Version: 1.0\nImplementation-Version: 2.3.4\n".to_vec(),
                ),
            ])
            .unwrap();
            assert_eq!(result[0].loader, loader);
            assert_eq!(result[0].version, "2.3.4");
            assert_eq!(result[0].dependencies[0].kind, "required");
        }
    }
    #[test]
    fn multi_loader_jars_use_the_active_loader_including_nested_descriptors() {
        let entries = [
            (
                "fabric.mod.json",
                fabric("fabric_view", json!({"fabricloader":">=0.18"})),
            ),
            ("META-INF/neoforge.mods.toml", neo_descriptor("neo_view")),
        ];
        let neo = parse_for(&entries, Loader::NeoForge).unwrap();
        assert_eq!(neo[0].id, "neo_view");
        assert_eq!(neo[0].loader, Loader::NeoForge);
        assert!(neo[0].dependencies.is_empty());
        assert_eq!(
            parse_for(&entries, Loader::Fabric).unwrap()[0].id,
            "fabric_view"
        );
        let child = jar(&entries);
        let outer = [
            ("META-INF/neoforge.mods.toml", neo_descriptor("owner")),
            (
                "META-INF/jarjar/metadata.json",
                br#"{"jars":[{"path":"nested/dual.jar"}]}"#.to_vec(),
            ),
            ("nested/dual.jar", child),
        ];
        let found = parse_for(&outer, Loader::NeoForge).unwrap();
        assert!(found.iter().any(|m| m.id == "neo_view" && m.bundled));
        assert!(!found.iter().any(|m| m.id == "fabric_view"));
        let malformed = [
            ("fabric.mod.json", b"broken".to_vec()),
            ("META-INF/neoforge.mods.toml", neo_descriptor("native")),
        ];
        assert!(parse_for(&malformed, Loader::NeoForge).is_ok());
        assert!(parse_for(&malformed, Loader::Fabric).is_err());
    }

    #[test]
    fn descriptorless_containers_expose_connector_and_its_declared_loader_version() {
        let nested = jar(&[("META-INF/neoforge.mods.toml", neo_descriptor("connector"))]);
        let mods = parse_for(
            &[
                (
                    "META-INF/MANIFEST.MF",
                    b"Manifest-Version: 1.0\nFabric-Loader-Version: 0.18.4\n".to_vec(),
                ),
                (
                    "META-INF/jarjar/metadata.json",
                    br#"{"jars":[{"path":"nested/connector.jar"}]}"#.to_vec(),
                ),
                ("nested/connector.jar", nested),
            ],
            Loader::NeoForge,
        )
        .unwrap();
        assert_eq!(mods[0].id, "connector");
        assert_eq!(mods[0].provided_versions["fabricloader"], "0.18.4");
        assert!(mods[0].bundled);
    }

    #[test]
    fn connector_requires_enabled_matching_neoforge_components_and_keeps_missing_dependencies() {
        let mut instance = instance();
        instance.loader = Some(crate::minecraft_instance::ModLoader {
            kind: Loader::NeoForge,
            version: "21.1.231".into(),
        });
        let mut connector = parse_for(
            &[("META-INF/neoforge.mods.toml", neo_descriptor("connector"))],
            Loader::NeoForge,
        )
        .unwrap();
        connector[0]
            .provided_versions
            .insert("fabricloader".into(), "0.18.4".into());
        let api = parse_for(
            &[(
                "META-INF/neoforge.mods.toml",
                neo_descriptor("forgified_fabric_api"),
            )],
            Loader::NeoForge,
        )
        .unwrap();
        let library = parse_for(
            &[(
                "META-INF/neoforge.mods.toml",
                neo_descriptor("fabric_api_base"),
            )],
            Loader::NeoForge,
        )
        .unwrap();
        let client = parse_for(
            &[(
                "fabric.mod.json",
                fabric(
                    "bridged",
                    json!({"fabricloader":">=0.18","fabric-api-base":"*","actually-missing":"*"}),
                ),
            )],
            Loader::NeoForge,
        )
        .unwrap();
        let mut jars = vec![
            fixture_jar("connector.jar", connector),
            fixture_jar("api.jar", api),
            fixture_jar("library.jar", library),
            fixture_jar("fabric.jar", client),
        ];
        let issues = check_dependencies(&instance, &jars);
        assert!(!issues.iter().any(|i| i.dependency == "loader"));
        assert!(
            !issues
                .iter()
                .any(|i| ["fabricloader", "fabric-api-base"].contains(&i.dependency.as_str()))
        );
        assert!(
            issues
                .iter()
                .any(|i| i.dependency == "actually-missing" && i.severity == "blocker")
        );
        assert!(
            issues
                .iter()
                .any(|i| i.dependency == "Fabric compatibility" && i.severity == "warning")
        );
        for disabled in [0, 1] {
            jars[disabled].enabled = false;
            assert!(
                check_dependencies(&instance, &jars)
                    .iter()
                    .any(|i| i.dependency == "loader" && i.severity == "blocker")
            );
            jars[disabled].enabled = true;
        }
        jars[0].mods[0].dependencies.push(Dependency {
            id: "minecraft".into(),
            range: json!(">=1.22"),
            kind: "required".into(),
        });
        assert!(
            check_dependencies(&instance, &jars)
                .iter()
                .any(|i| i.dependency == "loader" && i.severity == "blocker")
        );
    }

    #[test]
    fn shared_bundled_libraries_are_not_duplicate_top_level_mods_or_assumed_version_matches() {
        let mut library = parse(&[("fabric.mod.json", fabric("shared", json!({})))]).unwrap();
        library[0].bundled = true;
        let mut other = library.clone();
        other[0].version = "2.0".into();
        let consumer = parse(&[(
            "fabric.mod.json",
            fabric("owner", json!({"shared":">=2.0"})),
        )])
        .unwrap();
        let mut jars = vec![
            fixture_jar("a.jar", library),
            fixture_jar("b.jar", other),
            fixture_jar("owner.jar", consumer),
        ];
        let issues = check_dependencies(&instance(), &jars);
        assert!(!issues.iter().any(|i| i.severity == "blocker"));
        assert!(
            issues
                .iter()
                .any(|i| i.dependency == "shared" && i.severity == "warning")
        );
        jars[0].mods[0].bundled = false;
        jars[1].mods[0].bundled = false;
        assert!(
            check_dependencies(&instance(), &jars)
                .iter()
                .any(|i| i.detail == "Duplicate mod ID" && i.severity == "blocker")
        );
    }

    #[test]
    fn maven_unions_and_known_prereleases_compare_without_guessing_custom_versions() {
        for (version, range, expected) in [
            ("1.21.1", "[1.21],[1.21.1]", Some(true)),
            ("1.21.5", "[1.20,1.21),[1.22,1.23)", Some(false)),
            ("21.1.231", "[21.0.0-beta,)", Some(true)),
            ("21.1.231", "[*,)", Some(true)),
            ("1.0-beta.10", "[1.0-beta.2,1.0)", Some(true)),
            ("1.0-unknown-custom", ">=1.0", None),
        ] {
            assert_eq!(
                matches_range(version, &json!(range)),
                expected,
                "{version} {range}"
            );
        }
    }
    #[test]
    fn bundled_dependencies_are_visible_and_satisfy_requirements() {
        let nested = jar(&[("fabric.mod.json", fabric("library", json!({})))]);
        let outer = json!({"id":"owner","version":"1","depends":{"library":">=1.0"},"jars":[{"file":"nested/library.jar"}]});
        let mods = parse(&[
            ("fabric.mod.json", serde_json::to_vec(&outer).unwrap()),
            ("nested/library.jar", nested),
        ])
        .unwrap();
        assert_eq!(mods.len(), 2);
        let jar = Jar {
            path: "/fixture.jar".into(),
            filename: "fixture.jar".into(),
            enabled: true,
            mods,
            issues: vec![],
        };
        assert!(check_dependencies(&instance(), &[jar]).is_empty());
    }
    #[test]
    fn dependencies_distinguish_disabled_missing_duplicate_and_version_warnings() {
        let mods = parse(&[(
            "fabric.mod.json",
            fabric(
                "owner",
                json!({"missing":"*","minecraft":">=1.22","fabricloader":">=0.15"}),
            ),
        )])
        .unwrap();
        let mut jars = vec![Jar {
            path: "/fixture.jar".into(),
            filename: "fixture.jar".into(),
            enabled: true,
            mods,
            issues: vec![],
        }];
        let issues = check_dependencies(&instance(), &jars);
        assert!(
            issues
                .iter()
                .any(|i| i.dependency == "missing" && i.severity == "blocker")
        );
        assert!(
            issues
                .iter()
                .any(|i| i.dependency == "minecraft" && i.severity == "warning")
        );
        assert!(!issues.iter().any(|i| i.dependency == "fabricloader"));
        jars.push(jars[0].clone());
        assert!(
            check_dependencies(&instance(), &jars)
                .iter()
                .any(|i| i.detail == "Duplicate mod ID")
        );
        for jar in &mut jars {
            jar.enabled = false;
        }
        assert!(check_dependencies(&instance(), &jars).is_empty());
    }
    #[test]
    fn fabric_pre_release_bounds_and_line_breaks_in_strings_are_understood() {
        for (version, range, expected) in [
            ("0.6.13+mc1.21.1", "<0.6.0-", Some(false)),
            ("0.6.0-beta.1", ">=0.6.0-", Some(true)),
            ("0.6.0-beta.1", "<0.6.0-", Some(false)),
            ("0.5.9", "<0.6.0-", Some(true)),
            ("1.21.1", "~1.21-", Some(true)),
            ("1.21.1", "~1.21 <1.21.2-", Some(true)),
            ("custom", "<0.6.0-", None),
        ] {
            assert_eq!(
                matches_range(version, &json!(range)),
                expected,
                "{version} {range}"
            );
        }
        let mods = |id: &str, extra: &str| {
            let text = format!(
                "{{\"id\":\"{id}\",\"version\":\"1.0-custom\",\"description\":\"two\nlines \\\" \t\"{extra}}}"
            );
            Jar {
                path: format!("{id}.jar").into(),
                filename: format!("{id}.jar"),
                enabled: true,
                mods: parse(&[("fabric.mod.json", text.into_bytes())]).unwrap(),
                issues: vec![],
            }
        };
        assert!(parse(&[("fabric.mod.json", b"{\"id\":\"a\nb\"".to_vec())]).is_err());
        let instance = instance();
        let issues = |depends: &str| {
            let jars = [mods("a", depends), mods("b", "")];
            check_dependencies(&instance, &jars)
                .into_iter()
                .map(|issue| (issue.dependency, issue.severity))
                .collect::<Vec<_>>()
        };
        for understood in [">=1.21-beta.2", ">=1.15-alpha.19.38.b", "~1.21- <1.21.2-"] {
            let depends = format!(",\"depends\":{{\"minecraft\":\"{understood}\"}}");
            assert_eq!(issues(&depends), [], "{understood}");
        }
        assert_eq!(
            issues(",\"depends\":{\"minecraft\":\">=1.21.2-alpha.24.33.a\"}"),
            [("minecraft".to_owned(), "warning".to_owned())]
        );
        // An unclear conflict is for the player to review; a clear one is not.
        for (range, severity) in [("<2.0", "warning"), ("*", "blocker")] {
            assert_eq!(
                issues(&format!(",\"breaks\":{{\"b\":\"{range}\"}}")),
                [("b".to_owned(), severity.to_owned())]
            );
        }
    }
    #[test]
    fn loader_libraries_and_services_need_no_mod_descriptor() {
        let inspect = |loader, name: &str, content: &str| {
            let bytes = jar(&[(name, content.into())]);
            inspect_zip(Cursor::new(bytes), 0, &mut 0, Some(loader))
        };
        let manifest = "Manifest-Version: 1.0\nFMLModType: LIBRARY\n";
        let service = "META-INF/services/cpw.mods.modlauncher.api.ITransformationService";
        for loader in [Loader::Forge, Loader::NeoForge] {
            assert!(
                inspect(loader, "META-INF/MANIFEST.MF", manifest)
                    .unwrap()
                    .is_empty()
            );
            assert!(
                inspect(loader, service, "example.Service")
                    .unwrap()
                    .is_empty()
            );
            assert!(inspect(loader, "META-INF/MANIFEST.MF", "FMLModType: MOD\n").is_err());
        }
        assert!(inspect(Loader::Fabric, service, "example.Service").is_err());
    }
    #[test]
    fn supports_ranges_without_inventing_snapshot_ordering() {
        for (version, range, expected) in [
            ("1.21.1", ">=1.21 <1.22", true),
            ("2.0", "^1.2.3", false),
            ("0.3.4", "^0.3.0", true),
            ("1.22", "[1.21,1.22)", false),
            ("1.21.1", "1.21.x", true),
            ("1.21.1", "1.20 || 1.21.1", true),
            ("1.2.9", "~1.2.0", true),
        ] {
            assert_eq!(
                matches_range(version, &json!(range)),
                Some(expected),
                "{version} {range}"
            );
        }
        assert_eq!(matches_range("26w12a", &json!(">=26w10a")), None);
        assert_eq!(matches_range("26w12a", &json!("26w12a")), Some(true));
        assert_eq!(
            matches_range("1.21.1", &json!(["1.20", "1.21.1"])),
            Some(true)
        );
        assert_eq!(
            matches_range("1.21.1", &json!({"all":[">=1.21","<1.22"]})),
            Some(true)
        );
    }
    #[test]
    fn invalid_oversized_symlinked_and_missing_nested_payloads_are_rejected() {
        assert!(parse(&[("fabric.mod.json", b"{".to_vec())]).is_err());
        assert!(parse(&[("fabric.mod.json", vec![b' '; METADATA_LIMIT as usize + 1])]).is_err());
        assert!(
            parse(&[(
                "fabric.mod.json",
                serde_json::to_vec(
                    &json!({"id":"a","version":"1","jars":[{"file":"missing.jar"}]})
                )
                .unwrap()
            )])
            .is_err()
        );
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("real.jar");
        fs::write(
            &path,
            jar(&[("fabric.mod.json", fabric("safe", json!({})))]),
        )
        .unwrap();
        std::os::unix::fs::symlink(&path, temp.path().join("link.jar")).unwrap();
        assert!(inspect_jar(&temp.path().join("link.jar")).is_err());
        let before = fs::read(&path).unwrap();
        inspect_jar(&path).unwrap();
        assert_eq!(fs::read(&path).unwrap(), before);
    }
    #[test]
    fn malformed_metadata_and_wrong_loader_are_blockers_not_success() {
        let jar = Jar {
            path: "/bad.jar".into(),
            filename: "bad.jar".into(),
            enabled: true,
            mods: vec![],
            issues: vec!["Invalid descriptor".into()],
        };
        assert_eq!(
            check_dependencies(&instance(), &[jar])[0].severity,
            "blocker"
        );
        let mut mods = parse(&[("fabric.mod.json", fabric("owner", json!({})))]).unwrap();
        mods[0].loader = Loader::Forge;
        let jar = Jar {
            path: "/wrong.jar".into(),
            filename: "wrong.jar".into(),
            enabled: true,
            mods,
            issues: vec![],
        };
        assert!(
            check_dependencies(&instance(), &[jar])
                .iter()
                .any(|i| i.dependency == "loader" && i.severity == "blocker")
        );
    }
}

#[cfg(test)]
mod soft_range_tests {
    use super::*;
    use serde_json::json;
    fn jar(loader: Loader, range: &str) -> Jar {
        Jar {
            path: "/fixture.jar".into(),
            filename: "fixture.jar".into(),
            enabled: true,
            issues: vec![],
            mods: vec![ModMetadata {
                id: "example".into(),
                name: "Example".into(),
                version: "1.0".into(),
                loader,
                dependencies: vec![Dependency {
                    id: "minecraft".into(),
                    range: json!(range),
                    kind: "required".into(),
                }],
                provides: vec![],
                bundled: false,
                provided_versions: BTreeMap::new(),
                legacy_forge: None,
            }],
        }
    }
    #[test]
    fn bare_maven_versions_are_soft_requirements_for_forge_loaders() {
        let mut instance = super::tests::instance();
        instance.minecraft_version = "1.21.1".into();
        for loader in [Loader::NeoForge, Loader::Forge] {
            let issues = check_dependencies(&instance, &[jar(loader, "1.21")]);
            assert!(
                !issues.iter().any(|i| i.dependency == "minecraft"),
                "{issues:?}"
            );
            let issues = check_dependencies(&instance, &[jar(loader, "[1.21,1.21.1)")]);
            assert!(issues.iter().any(|i| i.dependency == "minecraft"));
        }
        let issues = check_dependencies(&instance, &[jar(Loader::Fabric, "1.21")]);
        assert!(issues.iter().any(|i| i.dependency == "minecraft"));
    }
}

#[cfg(test)]
mod catalog_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn snapshot_dependencies_use_official_manifest_order_and_missing_catalog_stays_unknown() {
        let versions = version_catalog(
            br#"{"versions":[{"id":"1.21.1"},{"id":"24w22a"},{"id":"24w21b"},{"id":"1.20.6"}]}"#,
        )
        .unwrap();
        let mut instance = super::tests::instance();
        instance.minecraft_version = "24w22a".into();
        let jar = Jar {
            path: "/fixture.jar".into(),
            filename: "fixture.jar".into(),
            enabled: true,
            issues: vec![],
            mods: vec![ModMetadata {
                id: "example".into(),
                name: "Example".into(),
                version: "1.0".into(),
                loader: Loader::Fabric,
                dependencies: vec![Dependency {
                    id: "minecraft".into(),
                    range: json!(">=24w21b"),
                    kind: "required".into(),
                }],
                provides: vec![],
                bundled: false,
                provided_versions: BTreeMap::new(),
                legacy_forge: None,
            }],
        };
        assert_eq!(
            check_dependencies(&instance, std::slice::from_ref(&jar))[0].detail,
            "Version range requires review"
        );
        assert!(
            check_dependencies_with_versions(
                &instance,
                std::slice::from_ref(&jar),
                &versions,
                None
            )
            .is_empty()
        );
        instance.minecraft_version = "1.20.6".into();
        assert_eq!(
            check_dependencies_with_versions(&instance, &[jar], &versions, None)[0].severity,
            "warning"
        );
    }
}
