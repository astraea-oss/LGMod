use std::{
    collections::HashSet,
    fs::File,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

pub const MANIFEST_VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectionManifest {
    pub version: u32,
    pub session_id: String,
    pub mount_token: String,
    pub base_root: PathBuf,
    pub mod_root: PathBuf,
    pub output_root: PathBuf,
    #[serde(default)]
    pub entries: Vec<ProjectionEntry>,
    #[serde(default)]
    pub writable_roots: Vec<PathBuf>,
    #[serde(default)]
    pub policy: Option<lgm_core::policy::WritePolicy>,
    #[serde(default)]
    pub diagnostics: Option<PathBuf>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ProjectionEntry {
    pub destination: PathBuf,
    #[serde(flatten)]
    pub source: EntrySource,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EntrySource {
    Mod { source: PathBuf },
    Whiteout,
}

impl ProjectionManifest {
    pub fn from_path(path: &Path) -> Result<Self> {
        let manifest = Self::from_path_for_recovery(path)?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Parse only durable identity and lexical path invariants.
    ///
    /// Recovery cannot require filesystem access through a disconnected mount.
    pub fn from_path_for_recovery(path: &Path) -> Result<Self> {
        let file = File::open(path)
            .with_context(|| format!("open projection manifest {}", path.display()))?;
        let manifest: Self = serde_json::from_reader(file)
            .with_context(|| format!("parse projection manifest {}", path.display()))?;
        manifest.validate_identity()?;
        Ok(manifest)
    }

    pub fn validate(&self) -> Result<()> {
        self.validate_identity()?;
        let base = self
            .base_root
            .canonicalize()
            .context("base_root does not resolve to an existing directory")?;
        if !base.is_dir() {
            bail!("base_root is not a directory: {}", base.display());
        }
        let mods = self
            .mod_root
            .canonicalize()
            .context("mod_root does not resolve to an existing directory")?;
        if !mods.is_dir() {
            bail!("mod_root is not a directory: {}", mods.display());
        }
        let output = self
            .output_root
            .canonicalize()
            .context("output_root does not resolve to an existing directory")?;
        if !output.is_dir() {
            bail!("output_root is not a directory: {}", output.display());
        }
        for (left_name, left, right_name, right) in [
            ("output_root", &output, "base_root", &base),
            ("mod_root", &mods, "base_root", &base),
            ("output_root", &output, "mod_root", &mods),
        ] {
            if left == right || left.starts_with(right) || right.starts_with(left) {
                bail!("{left_name} and {right_name} must not overlap");
            }
        }

        let mut destinations = HashSet::new();
        for entry in &self.entries {
            if !destinations.insert(entry.destination.clone()) {
                bail!("duplicate destination: {}", entry.destination.display());
            }
            if let EntrySource::Mod { source } = &entry.source {
                let resolved = mods.join(source);
                reject_symlink_components(&mods, source)?;
                let canonical = resolved
                    .canonicalize()
                    .with_context(|| format!("mod source does not exist: {}", source.display()))?;
                if !canonical.starts_with(&mods) || !canonical.is_file() {
                    bail!("mod source is not a regular file beneath mod_root");
                }
            }
        }
        Ok(())
    }

    fn validate_identity(&self) -> Result<()> {
        if self.version != MANIFEST_VERSION {
            bail!(
                "unsupported manifest version {}; expected {MANIFEST_VERSION}",
                self.version
            );
        }
        if self.session_id.is_empty() || self.mount_token.is_empty() {
            bail!("session_id and mount_token must not be empty");
        }
        for (label, root) in [
            ("base_root", &self.base_root),
            ("mod_root", &self.mod_root),
            ("output_root", &self.output_root),
        ] {
            if !root.is_absolute() {
                bail!("{label} must be absolute: {}", root.display());
            }
        }

        for entry in &self.entries {
            validate_relative(&entry.destination, "entry destination")?;
            if let EntrySource::Mod { source } = &entry.source {
                validate_relative(source, "mod source")?;
            }
        }
        for root in &self.writable_roots {
            validate_relative(root, "writable root")?;
        }
        Ok(())
    }

    pub fn is_writable(&self, path: &Path) -> bool {
        if let Some(policy) = &self.policy {
            return policy.rule(path, "write").is_some();
        }
        self.writable_roots
            .iter()
            .any(|root| path == root || path.starts_with(root))
    }
}

fn reject_symlink_components(root: &Path, relative: &Path) -> Result<()> {
    let mut candidate = root.to_path_buf();
    for component in relative.components() {
        candidate.push(component);
        if candidate.symlink_metadata()?.file_type().is_symlink() {
            bail!("mod source traverses a symlink: {}", relative.display());
        }
    }
    Ok(())
}

pub fn validate_relative(path: &Path, label: &str) -> Result<()> {
    if path.as_os_str().is_empty() || path.is_absolute() {
        bail!(
            "{label} must be a non-empty relative path: {}",
            path.display()
        );
    }
    for component in path.components() {
        match component {
            Component::Normal(_) => {}
            _ => bail!("{label} contains an unsafe component: {}", path.display()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    #[test]
    fn rejects_traversal_and_absolute_paths() {
        for path in ["../escape", "/absolute", "a/../../escape", "."] {
            assert!(
                validate_relative(Path::new(path), "test").is_err(),
                "{path}"
            );
        }
        assert!(validate_relative(Path::new("archive/pc/mod.archive"), "test").is_ok());
    }

    #[test]
    fn serialized_manifest_round_trips_through_the_worker_contract() {
        let temp = TempDir::new().unwrap();
        let base = temp.path().join("base");
        let mods = temp.path().join("mods");
        let output = temp.path().join("output");
        fs::create_dir(&base).unwrap();
        fs::create_dir(&mods).unwrap();
        fs::create_dir(&output).unwrap();
        fs::write(mods.join("source"), b"mod").unwrap();
        let manifest = ProjectionManifest {
            version: MANIFEST_VERSION,
            session_id: "round-trip".into(),
            mount_token: "token".into(),
            base_root: base,
            mod_root: mods,
            output_root: output,
            entries: vec![ProjectionEntry {
                destination: "destination".into(),
                source: EntrySource::Mod {
                    source: "source".into(),
                },
            }],
            writable_roots: vec!["cache".into()],
            policy: None,
            diagnostics: None,
        };
        let path = temp.path().join("manifest.json");
        fs::write(&path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
        let parsed = ProjectionManifest::from_path(&path).unwrap();
        assert_eq!(parsed.entries[0].destination, Path::new("destination"));
    }
}
