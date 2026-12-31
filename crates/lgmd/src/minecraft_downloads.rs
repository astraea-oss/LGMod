//! Files of an imported modpack that LGMod may not or cannot download itself.
//! The user gets them in a browser and hands them to LGMod.
use super::{Payload, Workspace, is_pack, staged_copy, store_payload};
use crate::minecraft_install;
use anyhow::{Context, Result, bail, ensure};
use lgm_core::{minecraft_instance::MinecraftInstance, paths::AppPaths, projection};
use lgm_proto::daemon::MinecraftWorkspaceRequest;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ManualDownload {
    pub id: String,
    pub project_id: u32,
    pub file_id: u32,
    /// Unknown without a CurseForge API key, like the filename and hash.
    pub name: Option<String>,
    pub filename: Option<String>,
    pub sha1: Option<String>,
    /// Where the user can download it.
    pub url: String,
    /// The instance is not complete without it. Others are added disabled.
    pub required: bool,
    /// Why LGMod did not download it.
    pub reason: String,
}

impl ManualDownload {
    fn label(&self) -> String {
        self.filename
            .clone()
            .or(self.name.clone())
            .unwrap_or_else(|| format!("file {} of project {}", self.file_id, self.project_id))
    }
}

/// The payload folder a file belongs in, by what it contains.
pub(super) fn kind_of(path: &Path, filename: &str) -> Option<&'static str> {
    let name = filename.to_ascii_lowercase();
    if name.ends_with(".jar") {
        return Some("mods");
    }
    if !name.ends_with(".zip") {
        return None;
    }
    ["resourcepacks", "shaderpacks"]
        .into_iter()
        .find(|kind| is_pack(path, kind).unwrap_or(false))
}

pub(super) fn valid_filename(name: &str) -> Result<()> {
    projection::validate_destination(name)?;
    ensure!(
        name.len() <= 200 && !name.contains(['/', '\\']) && !name.chars().any(char::is_control),
        "{name:?} is not a usable file name"
    );
    Ok(())
}

pub(super) fn ensure_complete(workspace: &Workspace) -> Result<()> {
    let missing = workspace
        .manual_downloads
        .iter()
        .filter(|download| download.required)
        .count();
    ensure!(
        missing == 0,
        "{missing} of this modpack's files must still be downloaded by hand; add or skip them first"
    );
    Ok(())
}

pub(super) fn add(
    paths: &AppPaths,
    instance: &MinecraftInstance,
    workspace: &mut Workspace,
    request: &MinecraftWorkspaceRequest,
) -> Result<()> {
    let path = Path::new(&request.path);
    ensure!(path.is_absolute(), "The file path must be absolute");
    let own_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .context("Invalid file name")?
        .to_owned();
    ensure!(
        !workspace.manual_downloads.is_empty(),
        "No downloads are missing from this instance"
    );
    let id = staged_copy(paths, path, |file| {
        let sha1 = minecraft_install::hash_file(file)?;
        let download = choose(&workspace.manual_downloads, &request.mod_id, &sha1)
            .with_context(|| format!("{own_name} was not added"))?
            .clone();
        // Browsers rename files that were downloaded before.
        let filename = download.filename.clone().unwrap_or(own_name);
        valid_filename(&filename)?;
        let kind = kind_of(file, &filename).with_context(|| {
            format!("{filename} is not a mod, resource pack or shader pack, so LGMod cannot add it")
        })?;
        let game = instance
            .game_directory
            .as_ref()
            .context("Game directory is missing")?;
        ensure!(
            game.join(kind).join(&filename).symlink_metadata().is_err()
                && !workspace
                    .mods
                    .iter()
                    .any(|m| m.kind == kind && m.filename == filename),
            "The instance already has {filename}; skip this download instead"
        );
        store_payload(
            paths,
            instance.loader.as_ref().map(|loader| loader.kind),
            workspace,
            file,
            Payload {
                filename,
                kind,
                enabled: download.required,
                unverified: download.sha1.is_none(),
            },
        )?;
        Ok(download.id)
    })?;
    skip(workspace, &id)
}

/// The entry this file is for: the one with its hash, or the user's choice where
/// the modpack does not say which file it means.
fn choose<'a>(
    downloads: &'a [ManualDownload],
    chosen: &str,
    sha1: &str,
) -> Result<&'a ManualDownload> {
    if !chosen.is_empty() {
        let download = find(downloads, chosen)?;
        ensure!(
            download.sha1.as_ref().is_none_or(|known| known == sha1),
            "It is not the file this modpack needs. Download exactly {}",
            download.label()
        );
        return Ok(download);
    }
    match downloads
        .iter()
        .find(|download| download.sha1.as_deref() == Some(sha1))
    {
        Some(download) => Ok(download),
        None if downloads.iter().any(|download| download.sha1.is_none()) => {
            bail!(
                "LGMod cannot tell which of the missing files this is; choose its entry in the list"
            )
        }
        None => bail!("It is none of the files this modpack still needs"),
    }
}
fn find<'a>(downloads: &'a [ManualDownload], id: &str) -> Result<&'a ManualDownload> {
    downloads
        .iter()
        .find(|download| download.id == id)
        .context("This download is no longer missing")
}

pub(super) fn skip(workspace: &mut Workspace, id: &str) -> Result<()> {
    find(&workspace.manual_downloads, id)?;
    workspace
        .manual_downloads
        .retain(|download| download.id != id);
    if workspace.manual_downloads.is_empty() {
        workspace.manual_links.clear();
    }
    Ok(())
}
