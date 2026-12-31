//! Static inspection of pre-1.13 Forge metadata. Never loads or executes Java.
use super::{Dependency, METADATA_LIMIT, ModMetadata, zip_bytes};
use crate::minecraft_instance::Loader;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Seek},
};

const MOD_ANNOTATIONS: [&str; 2] = [
    "Lnet/minecraftforge/fml/common/Mod;",
    "Lcpw/mods/fml/common/Mod;",
];
const CLASS_BUDGET: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyForgeInfo {
    pub kind: String,
    pub warnings: Vec<String>,
}

fn string<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}
fn checked(value: &str) -> Result<String> {
    ensure!(
        !value.is_empty() && value.len() <= 1024 && !value.chars().any(char::is_control),
        "Invalid legacy Forge metadata text"
    );
    Ok(value.to_owned())
}
fn id(value: &str) -> Result<String> {
    ensure!(
        !value.is_empty()
            && value.len() <= 64
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)),
        "Invalid legacy Forge mod ID"
    );
    Ok(value.to_ascii_lowercase())
}
fn dependency_id(value: &str) -> Result<String> {
    if value == "*" {
        return Ok(value.into());
    }
    id(value)
}
fn dependency(spec: &str, kind: &str) -> Result<Dependency> {
    let (name, range) = spec.split_once('@').unwrap_or((spec, "*"));
    Ok(Dependency {
        id: dependency_id(name.trim())?,
        range: Value::String(checked(range.trim())?),
        kind: kind.into(),
    })
}
fn annotation_dependencies(value: &str, warnings: &mut Vec<String>) -> Vec<Dependency> {
    let mut out = Vec::new();
    for spec in value.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        let parsed = (|| -> Result<Option<Dependency>> {
            let (instructions, target) = spec
                .split_once(':')
                .context("Missing dependency instruction")?;
            let instructions: Vec<_> = instructions.split('-').collect();
            ensure!(
                instructions
                    .iter()
                    .all(|s| matches!(*s, "required" | "before" | "after" | "client" | "server")),
                "Unknown dependency instruction"
            );
            ensure!(
                instructions
                    .iter()
                    .filter(|s| matches!(**s, "client" | "server"))
                    .count()
                    <= 1
                    && instructions
                        .iter()
                        .filter(|s| matches!(**s, "before" | "after"))
                        .count()
                        <= 1
                    && instructions.iter().filter(|s| **s == "required").count() <= 1
                    && instructions
                        .iter()
                        .any(|s| matches!(*s, "required" | "before" | "after")),
                "Conflicting dependency instructions"
            );
            if instructions.contains(&"server") {
                return Ok(None);
            }
            let kind = if instructions.contains(&"required") {
                "required"
            } else {
                "optional"
            };
            let dep = dependency(target, kind)?;
            ensure!(
                dep.id != "*" || kind != "required",
                "Required wildcard dependency is invalid"
            );
            if dep.id == "*" {
                return Ok(None);
            } // ordering relative to all mods
            Ok(Some(dep))
        })();
        match parsed {
            Ok(Some(d)) => out.push(d),
            Ok(None) => {}
            Err(_) => warnings.push(format!(
                "Legacy dependency declaration requires review: {spec}"
            )),
        }
    }
    out
}
fn metadata_dependencies(value: &Value, warnings: &mut Vec<String>) -> Vec<Dependency> {
    let mut out = Vec::new();
    for (field, kind) in [
        ("requiredMods", "required"),
        ("dependencies", "optional"),
        ("dependants", "optional"),
    ] {
        if value.get(field).is_none() {
            continue;
        }
        let Some(items) = value[field].as_array() else {
            warnings.push(format!("Legacy {field} declaration requires review"));
            continue;
        };
        for item in items {
            let parsed = item
                .as_str()
                .context("Non-string legacy dependency")
                .and_then(|s| dependency(s, kind));
            match parsed {
                Ok(d) if d.id != "*" => out.push(d),
                Ok(_) => {}
                Err(_) => warnings.push(format!(
                    "Legacy {field} declaration requires review: {item}"
                )),
            }
        }
    }
    out
}

pub(super) fn inspect<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    names: &BTreeSet<String>,
    manifest: &BTreeMap<String, String>,
    depth: usize,
    shared_budget: &mut u64,
) -> Result<Vec<ModMetadata>> {
    let mut canonical_manifest = BTreeMap::new();
    for (key, value) in manifest {
        if let Some(previous) = canonical_manifest.insert(key.to_ascii_lowercase(), value.clone()) {
            ensure!(previous == *value, "Conflicting legacy manifest attributes");
        }
    }
    let manifest = &canonical_manifest;
    let mut warnings = Vec::new();
    let mut metadata = BTreeMap::new();
    if let Some(bytes) = zip_bytes(zip, "mcmod.info", METADATA_LIMIT)? {
        // Forge reads this through a UTF-8 InputStreamReader, replacing invalid
        // characters. A bad descriptive file must not erase a valid @Mod.
        let decoded = String::from_utf8_lossy(&bytes);
        let parsed = (|| -> Result<BTreeMap<String, Value>> {
            let value: Value = serde_json::from_str(&decoded)?;
            let items = value
                .as_array()
                .or_else(|| value.get("modList").and_then(Value::as_array))
                .context("Invalid legacy Forge mod list")?;
            ensure!(
                items.len() <= 4096,
                "Too many legacy Forge metadata records"
            );
            let mut records = BTreeMap::new();
            for item in items {
                let key = id(string(item, "modid"))?;
                ensure!(
                    records.insert(key, item.clone()).is_none(),
                    "Duplicate legacy Forge metadata ID"
                );
            }
            Ok(records)
        })();
        match parsed {
            Ok(records) => metadata = records,
            Err(_) => warnings.push(
                "mcmod.info could not be parsed; using verified class annotations where available"
                    .into(),
            ),
        }
    }
    // Forge handles a cascaded tweaker before considering FMLCorePlugin.
    let hooks: Vec<_> = ["tweakclass", "fmlcoreplugin"]
        .into_iter()
        .find_map(|key| manifest.get(key).map(|value| (key, value)))
        .into_iter()
        .collect();
    for (_, class) in &hooks {
        ensure!(
            class.len() <= 512
                && class.split('.').all(|part| !part.is_empty()
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_$".contains(&b))),
            "Invalid legacy Forge entry point"
        );
        ensure!(
            names.contains(&format!("{}.class", class.replace('.', "/"))),
            "Declared legacy Forge entry point is missing: {class}"
        );
    }
    let class_names: Vec<_> = names
        .iter()
        .filter(|s| s.ends_with(".class") && !s.starts_with("META-INF/versions/"))
        .collect();
    ensure!(
        class_names.len() <= 8192,
        "Too many classes for legacy Forge inspection"
    );
    let mut annotations = Vec::new();
    let mut optifine_version = None;

    for name in class_names {
        let bytes = zip_bytes(zip, name, METADATA_LIMIT)?.context("Missing legacy class entry")?;
        *shared_budget = shared_budget
            .checked_add(bytes.len() as u64)
            .context("Class budget overflow")?;
        ensure!(
            *shared_budget <= CLASS_BUDGET as u64,
            "Legacy Forge class inspection budget exceeded"
        );
        let optifine = name == "Config.class"
            && manifest
                .get("tweakclass")
                .is_some_and(|s| s == "optifine.OptiFineForgeTweaker");
        if optifine
            || hooks
                .iter()
                .any(|(_, class)| name.as_str() == format!("{}.class", class.replace('.', "/")))
            || MOD_ANNOTATIONS
                .iter()
                .any(|a| bytes.windows(a.len()).any(|s| s == a.as_bytes()))
        {
            let class = Class::parse(&bytes)
                .with_context(|| format!("Inspect legacy Forge class {name}"))?;
            annotations.extend(class.mods);
            ensure!(
                annotations.len() <= 4096,
                "Too many legacy Forge mod annotations"
            );
            if optifine {
                optifine_version = class.constants.get("VERSION").cloned();
            }
        }
    }
    if manifest.contains_key("tweakclass")
        || (manifest.contains_key("fmlcoreplugin")
            && !manifest.contains_key("fmlcoreplugincontainsfmlmod"))
    {
        annotations.clear();
    }
    let annotated_ids = annotations
        .iter()
        .map(|a| {
            let raw = string(a, "modid");
            let parsed = id(raw)?;
            ensure!(raw == parsed, "Legacy @Mod ID must be lowercase");
            Ok(parsed)
        })
        .collect::<Result<BTreeSet<_>>>()?;
    ensure!(
        annotated_ids.len() == annotations.len(),
        "Duplicate legacy Forge @Mod ID"
    );
    let verified = !annotations.is_empty();
    if !verified && hooks.is_empty() && metadata.is_empty() {
        if !warnings.is_empty() {
            bail!("Malformed legacy Forge metadata without a verified mod entry point");
        }
        return Ok(vec![]);
    }
    if !verified && hooks.is_empty() {
        warnings
            .push("Legacy descriptive metadata found, but no @Mod entry point was verified".into());
        annotations.extend(
            metadata
                .values()
                .map(|v| serde_json::json!({"modid":string(v,"modid"),"useMetadata":true})),
        );
    }
    let mut out = Vec::new();
    for annotation in annotations {
        let modid = id(string(&annotation, "modid"))?;
        let info = metadata.get(&modid).cloned().unwrap_or(Value::Null);
        let mut warnings = warnings.clone();
        let prefer_info = annotation["useMetadata"] == true;
        for key in [
            "modid",
            "name",
            "version",
            "dependencies",
            "acceptedMinecraftVersions",
        ] {
            ensure!(
                annotation.get(key).is_none_or(Value::is_string),
                "Invalid legacy @Mod field {key}"
            );
        }
        ensure!(
            annotation.get("useMetadata").is_none_or(Value::is_boolean),
            "Invalid legacy @Mod useMetadata flag"
        );
        let name = [string(&info, "name"), string(&annotation, "name"), &modid]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap();
        let name = checked(name)?;
        // Forge uses the annotation's internal version for dependency checks;
        // the descriptive version in mcmod.info is only a fallback.
        let mut version = [string(&annotation, "version"), string(&info, "version")]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or("")
            .to_owned();
        if version.is_empty() || version.contains("${") {
            version = manifest
                .get("implementation-version")
                .filter(|s| !s.contains("${"))
                .cloned()
                .unwrap_or_else(|| "unresolved".into());
        }
        if version == "unresolved" {
            warnings.push("Legacy mod version could not be resolved from static metadata".into());
        }
        let mut dependencies = if prefer_info && info["useDependencyInformation"] == true {
            metadata_dependencies(&info, &mut warnings)
        } else if verified {
            annotation_dependencies(string(&annotation, "dependencies"), &mut warnings)
        } else {
            metadata_dependencies(&info, &mut warnings)
        };
        let accepted = string(&annotation, "acceptedMinecraftVersions");
        // Forge 1.12 explicitly broadens these historical declarations.
        let accepted = match accepted {
            "[1.12]" | "[1.12,1.12.1]" => "[1.12,1.12.2]",
            "[1.12.1]" => "[1.12.1,1.12.2]",
            other => other,
        };
        if !accepted.is_empty() {
            dependencies.push(dependency(&format!("minecraft@{accepted}"), "required")?);
        }
        dependencies.push(dependency("minecraft@(,1.13)", "required")?);
        if !hooks.is_empty() {
            warnings.push("Legacy Forge core plugin or tweaker is present; runtime compatibility requires review".into());
        }
        out.push(ModMetadata {
            id: modid,
            name,
            version: checked(&version)?,
            loader: Loader::Forge,
            dependencies,
            provides: vec![],
            bundled: depth > 0,
            provided_versions: BTreeMap::new(),
            legacy_forge: Some(LegacyForgeInfo {
                kind: if verified { "mod" } else { "metadata_only" }.into(),
                warnings,
            }),
        });
    }
    if out.is_empty() && !hooks.is_empty() {
        let (kind, class) = hooks[0];
        let optifine = class == "optifine.OptiFineForgeTweaker";
        let name = manifest.get("tweakname").cloned().unwrap_or_else(|| {
            if optifine {
                "OptiFine".into()
            } else {
                format!(
                    "Legacy {}: {class}",
                    if kind == "tweakclass" {
                        "tweaker"
                    } else {
                        "core plugin"
                    }
                )
            }
        });
        let version = optifine_version
            .or_else(|| manifest.get("tweakversion").cloned())
            .or_else(|| manifest.get("implementation-version").cloned())
            .unwrap_or_else(|| "unresolved".into());
        warnings.push("Legacy entry point is present; its dependencies and runtime compatibility require review".into());
        out.push(ModMetadata {
            id: format!(
                "legacy_{}.{}",
                if kind == "tweakclass" {
                    "tweaker"
                } else {
                    "coremod"
                },
                class.to_ascii_lowercase()
            ),
            name: checked(&name)?,
            version: checked(&version)?,
            loader: Loader::Forge,
            dependencies: vec![dependency("minecraft@(,1.13)", "required")?],
            provides: vec![],
            bundled: depth > 0,
            provided_versions: BTreeMap::new(),
            legacy_forge: Some(LegacyForgeInfo {
                kind: if kind == "tweakclass" {
                    "tweaker"
                } else {
                    "coremod"
                }
                .into(),
                warnings,
            }),
        });
    }
    Ok(out)
}

// A small checked reader for class-level annotations and ConstantValue fields.
// Method bodies and JVM instructions are skipped, never interpreted.
struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).context("Class offset overflow")?;
        let out = self
            .bytes
            .get(self.pos..end)
            .context("Truncated Java class")?;
        self.pos = end;
        Ok(out)
    }
    fn u1(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u2(&mut self) -> Result<usize> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into()?) as usize)
    }
    fn u4(&mut self) -> Result<usize> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into()?) as usize)
    }
}
#[derive(Default, Clone)]
enum Constant {
    Utf(Vec<u8>),
    Integer(i32),
    String(usize),
    #[default]
    Other,
}
struct Class {
    mods: Vec<Value>,
    constants: BTreeMap<String, String>,
}
fn utf(cp: &[Constant], index: usize) -> Result<String> {
    let Some(Constant::Utf(bytes)) = cp.get(index) else {
        bail!("Invalid Java UTF8 constant reference")
    };
    // Class files store JVM "modified UTF-8": NUL is C0 80 and supplementary
    // characters are CESU-8 surrogate pairs. Decode that exactly.
    if let Ok(s) = std::str::from_utf8(bytes) {
        return Ok(s.into());
    }
    modified_utf8(bytes).context("Unsupported modified UTF-8 metadata string")
}
fn modified_utf8(bytes: &[u8]) -> Option<String> {
    let mut units = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        let cont = |j: usize| {
            bytes
                .get(j)
                .filter(|c| *c & 0xc0 == 0x80)
                .map(|c| u16::from(c & 0x3f))
        };
        if b & 0x80 == 0 && b != 0 {
            units.push(u16::from(b));
            i += 1;
        } else if b & 0xe0 == 0xc0 {
            units.push((u16::from(b & 0x1f) << 6) | cont(i + 1)?);
            i += 2;
        } else if b & 0xf0 == 0xe0 {
            units.push((u16::from(b & 0x0f) << 12) | (cont(i + 1)? << 6) | cont(i + 2)?);
            i += 3;
        } else {
            return None;
        }
    }
    String::from_utf16(&units).ok()
}
fn annotation(r: &mut Reader<'_>, cp: &[Constant], depth: usize) -> Result<(String, Value)> {
    ensure!(depth < 16, "Java annotation nesting limit exceeded");
    let kind = utf(cp, r.u2()?)?;
    let count = r.u2()?;
    let mut fields = Map::new();
    for _ in 0..count {
        let name = utf(cp, r.u2()?)?;
        ensure!(
            fields.insert(name, element(r, cp, depth + 1)?).is_none(),
            "Duplicate Java annotation field"
        );
    }
    Ok((kind, Value::Object(fields)))
}
fn element(r: &mut Reader<'_>, cp: &[Constant], depth: usize) -> Result<Value> {
    ensure!(depth < 16, "Java annotation nesting limit exceeded");
    Ok(match r.u1()? {
        // Unrelated annotations (e.g. kotlin.Metadata) may hold arbitrary
        // binary-ish strings; only @Mod fields are validated downstream.
        b's' => utf(cp, r.u2()?).map_or(Value::Null, Value::String),
        b'Z' => {
            let Some(Constant::Integer(v)) = cp.get(r.u2()?) else {
                bail!("Invalid annotation boolean")
            };
            Value::Bool(*v != 0)
        }
        b'B' | b'C' | b'D' | b'F' | b'I' | b'J' | b'S' => {
            r.u2()?;
            Value::Null
        }
        b'e' => {
            r.u2()?;
            r.u2()?;
            Value::Null
        }
        b'c' => {
            r.u2()?;
            Value::Null
        }
        b'@' => annotation(r, cp, depth + 1)?.1,
        b'[' => {
            let n = r.u2()?;
            let mut values = Vec::new();
            for _ in 0..n {
                values.push(element(r, cp, depth + 1)?);
            }
            Value::Array(values)
        }
        _ => bail!("Unknown Java annotation value type"),
    })
}
impl Class {
    fn parse(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader { bytes, pos: 0 };
        ensure!(r.u4()? == 0xcafebabe, "Invalid Java class magic");
        r.u2()?;
        r.u2()?;
        let count = r.u2()?;
        let mut cp = vec![Constant::Other; count];
        let mut i = 1;
        while i < count {
            cp[i] = match r.u1()? {
                1 => {
                    let n = r.u2()?;
                    Constant::Utf(r.take(n)?.to_vec())
                }
                3 => Constant::Integer(i32::from_be_bytes(r.take(4)?.try_into()?)),
                4 => {
                    r.take(4)?;
                    Constant::Other
                }
                5 | 6 => {
                    r.take(8)?;
                    i += 1;
                    ensure!(i < count, "Invalid wide Java constant");
                    Constant::Other
                }
                8 => Constant::String(r.u2()?),
                7 | 16 | 19 | 20 => {
                    r.take(2)?;
                    Constant::Other
                }
                9 | 10 | 11 | 12 | 17 | 18 => {
                    r.take(4)?;
                    Constant::Other
                }
                15 => {
                    r.take(3)?;
                    Constant::Other
                }
                _ => bail!("Unknown Java constant pool tag"),
            };
            i += 1;
        }
        r.take(6)?;
        let n = r.u2()?;
        r.take(n * 2)?;
        let mut out = Self {
            mods: vec![],
            constants: BTreeMap::new(),
        };
        for fields in [true, false] {
            let count = r.u2()?;
            for _ in 0..count {
                r.u2()?;
                let field = r.u2()?;
                r.u2()?;
                let count = r.u2()?;
                for _ in 0..count {
                    let name = utf(&cp, r.u2()?)?;
                    let n = r.u4()?;
                    let data = r.take(n)?;
                    if fields && name == "ConstantValue" && data.len() == 2 {
                        let index = u16::from_be_bytes(data.try_into()?) as usize;
                        if cp.get(field).is_some_and(
                            |c| matches!(c, Constant::Utf(bytes) if bytes == b"VERSION"),
                        ) && let Some(Constant::String(index)) = cp.get(index)
                        {
                            out.constants.insert(utf(&cp, field)?, utf(&cp, *index)?);
                        }
                    }
                }
            }
        }
        let count = r.u2()?;
        for _ in 0..count {
            let name = utf(&cp, r.u2()?)?;
            let n = r.u4()?;
            let data = r.take(n)?;
            if name == "RuntimeVisibleAnnotations" {
                let mut a = Reader {
                    bytes: data,
                    pos: 0,
                };
                let count = a.u2()?;
                for _ in 0..count {
                    let (kind, value) = annotation(&mut a, &cp, 0)?;
                    if MOD_ANNOTATIONS.contains(&kind.as_str()) {
                        out.mods.push(value);
                    }
                }
                ensure!(a.pos == data.len(), "Trailing Java annotation data");
            }
        }
        ensure!(r.pos == bytes.len(), "Trailing Java class data");
        Ok(out)
    }
}

#[cfg(test)]
#[path = "legacy_forge_tests.rs"]
mod tests;
