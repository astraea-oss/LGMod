use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{BufReader, BufWriter, Read, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use compress_tools::{ArchiveContents, ArchiveIterator};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zip::ZipArchive;

const MAX_ENTRIES: usize = 20_000;
const MAX_FILE_SIZE: u64 = 2 * 1024 * 1024 * 1024;
const MAX_TOTAL_SIZE: u64 = 8 * 1024 * 1024 * 1024;
const MAX_COMPRESSION_RATIO: u64 = 1_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchivePreview {
    pub archive_path: PathBuf,
    pub suggested_name: String,
    pub format: String,
    pub sha256: String,
    pub archive_size: u64,
    pub unpacked_size: u64,
    pub entry_count: usize,
    pub recognized_count: usize,
    pub files: Vec<PreviewFile>,
    pub warnings: Vec<String>,
    pub can_import: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewFile {
    pub source_path: String,
    pub destination: Option<String>,
    pub kind: String,
    pub size: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArchiveMapping {
    pub source_path: String,
    /// Empty means explicitly exclude this entry.
    pub destination: String,
}

pub fn preview_archive_mapped(path: &Path, mappings: &[ArchiveMapping]) -> Result<ArchivePreview> {
    let mut preview = preview_archive(path)?;
    apply_mappings(&mut preview, mappings)?;
    Ok(preview)
}

pub fn apply_mappings(preview: &mut ArchivePreview, mappings: &[ArchiveMapping]) -> Result<()> {
    let mut seen = std::collections::BTreeSet::new();
    for mapping in mappings {
        if !seen.insert(&mapping.source_path) {
            bail!("duplicate source mapping: {}", mapping.source_path);
        }
        let file = preview
            .files
            .iter_mut()
            .find(|file| file.source_path == mapping.source_path)
            .context("mapping references a file absent from this archive")?;
        file.destination = if mapping.destination.is_empty() {
            None
        } else {
            let destination = normalize_archive_path(&mapping.destination)?;
            if destination != mapping.destination
                || cp77_destination(&destination).as_deref() != Some(&destination)
            {
                bail!(
                    "destination must be a relative file inside a supported Cyberpunk mod root: {}",
                    mapping.destination
                );
            }
            Some(destination)
        };
        file.kind = file
            .destination
            .as_deref()
            .map(cp77_kind)
            .unwrap_or("unrecognized")
            .into();
    }
    let mut destinations = std::collections::BTreeSet::new();
    for file in &preview.files {
        if let Some(destination) = &file.destination
            && !destinations.insert(destination.to_ascii_lowercase())
        {
            bail!("multiple archive entries map to the same game file: {destination}");
        }
    }
    // A file cannot also be the parent directory of another mapped file.
    for destination in &destinations {
        let mut parent = Path::new(destination).parent();
        while let Some(path) = parent {
            if destinations.contains(path.to_string_lossy().as_ref()) {
                bail!("file/directory mapping collision: {destination}");
            }
            parent = path.parent();
        }
    }
    preview.recognized_count = destinations.len();
    preview.can_import = !destinations.is_empty();
    preview.warnings.clear();
    let ignored = preview.files.len() - preview.recognized_count;
    if ignored > 0 {
        preview.warnings.push(format!(
            "{ignored} excluded or unrecognized file(s) will not be installed."
        ));
    }
    if !preview.can_import {
        preview
            .warnings
            .push("Map at least one file to a supported mod root before importing.".into());
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub struct ExtractedArchive {
    pub sha256: String,
    pub format: String,
    pub files: Vec<ExtractedFile>,
}

#[derive(Clone, Debug)]
pub struct ExtractedFile {
    pub source_path: String,
    pub destination: String,
    pub kind: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug)]
struct RawEntry {
    path: String,
    size: u64,
    compressed_size: u64,
    is_directory: bool,
    is_link: bool,
}

pub fn preview_archive(path: &Path) -> Result<ArchivePreview> {
    let metadata = path
        .metadata()
        .with_context(|| format!("read archive metadata {}", path.display()))?;
    if !metadata.is_file() {
        bail!("archive path is not a regular file");
    }
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)
        .context("archive has no file extension")?;
    let (format, entries) = match extension.as_str() {
        "zip" => ("zip", zip_entries(path)?),
        "7z" => ("7z", seven_zip_entries(path)?),
        "rar" => ("rar", native_archive_entries(path)?),
        _ => bail!("unsupported archive format; choose a .zip, .7z or .rar file"),
    };
    enforce_limits(&entries, metadata.len())?;
    let normalized_paths = entries
        .iter()
        .filter(|entry| !entry.is_directory)
        .map(|entry| normalize_archive_path(&entry.path))
        .collect::<Result<Vec<_>>>()?;
    // Some REDmod downloads are intended to be unpacked inside mods/, so the
    // archive starts at <name>/info.json. Require accompanying REDmod payload
    // roots rather than treating every arbitrary info.json as a mod package.
    let redmod_roots: Vec<&str> = normalized_paths
        .iter()
        .filter_map(|path| {
            let root = path.strip_suffix("/info.json")?;
            if cp77_destination(path).is_some() {
                return None;
            }
            normalized_paths
                .iter()
                .any(|candidate| {
                    candidate
                        .strip_prefix(&format!("{root}/"))
                        .is_some_and(|tail| {
                            ["scripts/", "archives/", "tweaks/"]
                                .iter()
                                .any(|prefix| tail.starts_with(prefix))
                        })
                })
                .then_some(root)
        })
        .collect();

    let mut warnings = Vec::new();
    let mut files = Vec::new();
    for entry in entries.iter().filter(|entry| !entry.is_directory) {
        if entry.is_link {
            bail!(
                "archive contains a link, which LGMod does not import: {}",
                entry.path
            );
        }
        let normalized = normalize_archive_path(&entry.path)?;
        let destination = cp77_destination(&normalized).or_else(|| {
            redmod_roots.iter().find_map(|root| {
                let tail = normalized.strip_prefix(&format!("{root}/"))?;
                let name = root.rsplit('/').next()?;
                Some(format!("mods/{name}/{tail}"))
            })
        });
        let kind = destination
            .as_deref()
            .map(cp77_kind)
            .unwrap_or("unrecognized")
            .to_owned();
        files.push(PreviewFile {
            source_path: normalized,
            destination,
            kind,
            size: entry.size,
        });
    }
    let recognized_count = files
        .iter()
        .filter(|file| file.destination.is_some())
        .count();
    if recognized_count == 0 {
        warnings.push("No supported Cyberpunk mod layout was recognized.".into());
    }
    let ignored_count = files.len().saturating_sub(recognized_count);
    if ignored_count > 0 {
        warnings.push(format!(
            "{ignored_count} documentation or unrecognized file(s) will not be installed."
        ));
    }
    let unpacked_size = entries.iter().map(|entry| entry.size).sum();
    let suggested_name = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("Imported mod")
        .to_owned();
    Ok(ArchivePreview {
        archive_path: path.to_path_buf(),
        suggested_name,
        format: format.into(),
        sha256: sha256(path)?,
        archive_size: metadata.len(),
        unpacked_size,
        entry_count: files.len(),
        recognized_count,
        files,
        warnings,
        can_import: recognized_count > 0,
    })
}

pub fn extract_archive(
    path: &Path,
    destination: &Path,
    expected_sha256: &str,
) -> Result<ExtractedArchive> {
    extract_archive_with_progress(path, destination, expected_sha256, |_, _, _| Ok(()))
}

pub fn extract_archive_with_progress(
    path: &Path,
    destination: &Path,
    expected_sha256: &str,
    progress: impl FnMut(u64, u64, &str) -> Result<()>,
) -> Result<ExtractedArchive> {
    extract_archive_mapped_with_progress(path, destination, expected_sha256, &[], progress)
}

pub fn extract_archive_mapped_with_progress(
    path: &Path,
    destination: &Path,
    expected_sha256: &str,
    overrides: &[ArchiveMapping],
    mut progress: impl FnMut(u64, u64, &str) -> Result<()>,
) -> Result<ExtractedArchive> {
    let preview = preview_archive_mapped(path, overrides)?;
    if preview.sha256 != expected_sha256 {
        bail!("archive changed after it was previewed");
    }
    if !preview.can_import {
        bail!("archive has no recognized Cyberpunk mod files");
    }
    fs::create_dir(destination)
        .with_context(|| format!("create import staging directory {}", destination.display()))?;
    fs::set_permissions(destination, fs::Permissions::from_mode(0o700))?;
    let total = preview.files.iter().map(|file| file.size).sum();
    let mappings: BTreeMap<String, String> = preview
        .files
        .iter()
        .filter_map(|file| Some((file.source_path.clone(), file.destination.clone()?)))
        .collect();
    progress(0, total, "Extracting archive")?;
    let result = match preview.format.as_str() {
        "zip" => extract_zip(path, destination, &mappings, total, &mut progress),
        "7z" => extract_seven_zip(path, destination, &mappings, total, &mut progress),
        "rar" => extract_native_archive(path, destination, &mappings, total, &mut progress),
        _ => bail!("unsupported archive format"),
    };
    let extracted = result.context("extract archive into private staging")?;
    Ok(ExtractedArchive {
        sha256: preview.sha256,
        format: preview.format,
        files: extracted,
    })
}

fn zip_entries(path: &Path) -> Result<Vec<RawEntry>> {
    let file = File::open(path)?;
    let mut archive = ZipArchive::new(BufReader::new(file)).context("read ZIP directory")?;
    if archive.len() > MAX_ENTRIES {
        bail!("archive has too many entries (maximum {MAX_ENTRIES})");
    }
    let mut entries = Vec::with_capacity(archive.len());
    for index in 0..archive.len() {
        let file = archive
            .by_index(index)
            .with_context(|| format!("read ZIP entry {index}"))?;
        entries.push(RawEntry {
            path: file.name().context("decode ZIP entry name")?.into_owned(),
            size: file.size(),
            compressed_size: file.compressed_size(),
            is_directory: file.is_dir(),
            is_link: file.is_symlink(),
        });
    }
    Ok(entries)
}

fn seven_zip_entries(path: &Path) -> Result<Vec<RawEntry>> {
    native_archive_entries(path).context("read 7z directory")
}

// Decode entries as bytes only: libarchive never gets a destination path and
// cannot restore archive permissions, links or special files into the store.
fn native_archive_reader(path: &Path) -> Result<ArchiveIterator<BufReader<File>>> {
    let mut file = File::open(path)?;
    let mut signature = [0_u8; 8];
    let count = file.read(&mut signature)?;
    if !(count >= 6 && &signature[..6] == b"7z\xbc\xaf\x27\x1c"
        || count >= 7 && &signature[..7] == b"Rar!\x1a\x07\x00"
        || count == 8 && &signature == b"Rar!\x1a\x07\x01\x00")
    {
        bail!("file does not contain a supported 7z or RAR archive");
    }
    use std::io::{Seek, SeekFrom};
    file.seek(SeekFrom::Start(0))?;
    ArchiveIterator::from_read(BufReader::new(file)).context("open 7z/RAR archive")
}

fn native_archive_entry(path: String, metadata: libc::stat) -> Result<RawEntry> {
    normalize_archive_path(&path)?;
    let file_type = metadata.st_mode & libc::S_IFMT;
    let is_directory = file_type == libc::S_IFDIR;
    if !is_directory && file_type != libc::S_IFREG {
        bail!("7z/RAR archive contains a link or special file: {path}");
    }
    let size = u64::try_from(metadata.st_size).context("invalid RAR entry size")?;
    Ok(RawEntry {
        path,
        size,
        // libarchive exposes unpacked size; enforce the ratio against the
        // actual archive length rather than guessing per-entry packed sizes.
        compressed_size: 0,
        is_directory,
        is_link: false,
    })
}

fn native_archive_entries(path: &Path) -> Result<Vec<RawEntry>> {
    let mut reader = native_archive_reader(path)?;
    let mut entries = Vec::new();
    let mut declared_total = 0_u64;
    while let Some(header) = reader.next_header() {
        match header {
            ArchiveContents::StartOfEntry(path, metadata) => {
                if entries.len() == MAX_ENTRIES {
                    bail!("archive has too many entries (maximum {MAX_ENTRIES})");
                }
                let entry = native_archive_entry(path, metadata)?;
                declared_total = declared_total
                    .checked_add(entry.size)
                    .context("archive unpacked size overflow")?;
                if entry.size > MAX_FILE_SIZE || declared_total > MAX_TOTAL_SIZE {
                    bail!("7z/RAR archive exceeds import limits");
                }
                entries.push(entry);
            }
            ArchiveContents::Err(error) => return Err(error).context("read 7z/RAR directory"),
            _ => bail!("unexpected RAR directory event"),
        }
    }
    reader.close().context("close 7z/RAR directory")?;
    Ok(entries)
}

type NativeOutput = (String, PathBuf, BufWriter<File>);
type NativeExtractionEntry = (RawEntry, Option<NativeOutput>, u64);

fn extract_native_archive(
    path: &Path,
    destination: &Path,
    mappings: &BTreeMap<String, String>,
    total: u64,
    progress: &mut dyn FnMut(u64, u64, &str) -> Result<()>,
) -> Result<Vec<ExtractedFile>> {
    let mut reader = native_archive_reader(path)?;
    let mut extracted = Vec::new();
    let mut current: Option<NativeExtractionEntry> = None;
    let mut completed = 0_u64;
    let mut declared_total = 0_u64;
    let mut count = 0_usize;
    for event in reader.by_ref() {
        match event {
            ArchiveContents::StartOfEntry(path, metadata) => {
                if current.is_some() {
                    bail!("7z/RAR entry was not completed");
                }
                let mut entry = native_archive_entry(path, metadata)?;
                count += 1;
                declared_total = declared_total
                    .checked_add(entry.size)
                    .context("7z/RAR size overflow")?;
                if count > MAX_ENTRIES
                    || entry.size > MAX_FILE_SIZE
                    || declared_total > MAX_TOTAL_SIZE
                {
                    bail!("7z/RAR archive exceeds import limits");
                }
                entry.path = normalize_archive_path(&entry.path)?;
                let output = if !entry.is_directory {
                    if let Some(mapped) = mappings.get(&entry.path) {
                        let output = destination.join(mapped);
                        fs::create_dir_all(output.parent().context("missing staged parent")?)?;
                        let file = OpenOptions::new()
                            .write(true)
                            .create_new(true)
                            .mode(0o600)
                            .open(&output)?;
                        Some((mapped.clone(), output, BufWriter::new(file)))
                    } else {
                        None
                    }
                } else {
                    None
                };
                current = Some((entry, output, 0));
            }
            ArchiveContents::DataChunk(bytes) => {
                let (entry, output, written) =
                    current.as_mut().context("7z/RAR data without an entry")?;
                *written = written
                    .checked_add(bytes.len() as u64)
                    .context("7z/RAR size overflow")?;
                if *written > entry.size || completed.saturating_add(*written) > MAX_TOTAL_SIZE {
                    bail!("7z/RAR entry exceeds its declared size: {}", entry.path);
                }
                if let Some((_, _, writer)) = output {
                    writer.write_all(&bytes)?;
                }
                progress(
                    completed.saturating_add(*written),
                    total,
                    &format!("Extracting {}", entry.path),
                )?;
            }
            ArchiveContents::EndOfEntry => {
                let (entry, output, written) =
                    current.take().context("7z/RAR end without an entry")?;
                if written != entry.size {
                    bail!(
                        "7z/RAR entry size does not match its header: {}",
                        entry.path
                    );
                }
                if let Some((mapped, output, mut writer)) = output {
                    writer.flush()?;
                    writer.get_ref().sync_all()?;
                    drop(writer);
                    extracted.push(extracted_file(entry.path.clone(), mapped, &output)?);
                }
                completed += written;
                progress(completed, total, &format!("Extracted {}", entry.path))?;
            }
            ArchiveContents::Err(error) => return Err(error).context("decode 7z/RAR archive"),
        }
    }
    if current.is_some() || completed != total {
        bail!("7z/RAR archive ended before all previewed bytes were extracted");
    }
    reader.close().context("close 7z/RAR archive")?;
    Ok(extracted)
}

fn extract_zip(
    path: &Path,
    destination: &Path,
    mappings: &BTreeMap<String, String>,
    total: u64,
    progress: &mut dyn FnMut(u64, u64, &str) -> Result<()>,
) -> Result<Vec<ExtractedFile>> {
    let file = File::open(path)?;
    let mut archive = ZipArchive::new(BufReader::new(file)).context("read ZIP directory")?;
    let mut extracted = Vec::new();
    let mut completed = 0_u64;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().context("decode ZIP entry name")?.into_owned();
        if entry.is_symlink() {
            bail!("archive contains a link: {name}");
        }
        let source_path = normalize_archive_path(&name)?;
        let size = entry.size();
        let Some(destination_path) = mappings.get(&source_path).cloned() else {
            completed = completed.saturating_add(size);
            progress(completed, total, &format!("Skipping {source_path}"))?;
            continue;
        };
        let output = destination.join(&destination_path);
        let starting = completed;
        let message = format!("Extracting {source_path}");
        write_stream(&mut entry, &output, size, &mut |written| {
            progress(starting.saturating_add(written), total, &message)
        })?;
        completed = completed.saturating_add(size);
        extracted.push(extracted_file(source_path, destination_path, &output)?);
    }
    Ok(extracted)
}

fn extract_seven_zip(
    path: &Path,
    destination: &Path,
    mappings: &BTreeMap<String, String>,
    total: u64,
    progress: &mut dyn FnMut(u64, u64, &str) -> Result<()>,
) -> Result<Vec<ExtractedFile>> {
    extract_native_archive(path, destination, mappings, total, progress)
        .context("decode 7z archive")
}

fn write_stream(
    reader: &mut dyn Read,
    destination: &Path,
    expected_size: u64,
    progress: &mut dyn FnMut(u64) -> Result<()>,
) -> Result<()> {
    let parent = destination
        .parent()
        .context("file destination has no parent")?;
    fs::create_dir_all(parent)?;
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(destination)
        .with_context(|| format!("create staged file {}", destination.display()))?;
    let mut writer = BufWriter::new(file);
    let copied = copy_with_progress(reader, &mut writer, expected_size, progress)?;
    if copied != expected_size {
        bail!("archive entry size changed while extracting");
    }
    writer.flush()?;
    writer.get_ref().sync_all()?;
    Ok(())
}

fn copy_with_progress(
    reader: &mut dyn Read,
    writer: &mut dyn Write,
    expected_size: u64,
    progress: &mut dyn FnMut(u64) -> Result<()>,
) -> Result<u64> {
    let mut limited = reader.take(expected_size.saturating_add(1));
    let mut buffer = [0_u8; 128 * 1024];
    let mut copied = 0_u64;
    loop {
        let read = limited.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        writer.write_all(&buffer[..read])?;
        copied = copied.saturating_add(read as u64);
        progress(copied)?;
    }
    Ok(copied)
}

fn extracted_file(
    source_path: String,
    destination: String,
    output: &Path,
) -> Result<ExtractedFile> {
    Ok(ExtractedFile {
        source_path,
        kind: cp77_kind(&destination).to_owned(),
        size: output.metadata()?.len(),
        sha256: sha256(output)?,
        destination,
    })
}

fn enforce_limits(entries: &[RawEntry], archive_size: u64) -> Result<()> {
    if entries.len() > MAX_ENTRIES {
        bail!("archive has too many entries (maximum {MAX_ENTRIES})");
    }
    let mut total = 0_u64;
    let mut compressed_total = 0_u64;
    for entry in entries {
        if entry.size > MAX_FILE_SIZE {
            bail!(
                "archive entry is larger than the 2 GiB limit: {}",
                entry.path
            );
        }
        total = total
            .checked_add(entry.size)
            .context("archive unpacked size overflow")?;
        compressed_total = compressed_total.saturating_add(entry.compressed_size);
    }
    if total > MAX_TOTAL_SIZE {
        bail!("archive expands beyond the 8 GiB import limit");
    }
    ensure_ratio(total, compressed_total.max(archive_size))
}
pub(crate) fn ensure_ratio(unpacked: u64, compressed: u64) -> Result<()> {
    if unpacked > compressed.max(1).saturating_mul(MAX_COMPRESSION_RATIO) {
        bail!("archive compression ratio exceeds the safety limit");
    }
    Ok(())
}

fn normalize_archive_path(value: &str) -> Result<String> {
    let portable = value.replace('\\', "/");
    let path = Path::new(&portable);
    if path.is_absolute() {
        bail!("archive contains an absolute path: {value}");
    }
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("archive path escapes its root: {value}")
            }
        }
    }
    if parts.is_empty() {
        bail!("archive contains an empty file path");
    }
    Ok(parts.join("/"))
}

fn cp77_destination(path: &str) -> Option<String> {
    let components: Vec<&str> = path.split('/').collect();
    for index in 0..components.len() {
        let rest = &components[index..];
        let recognized = matches_prefix(rest, &["archive", "pc", "mod"])
            || matches_prefix(rest, &["r6", "scripts"])
            || matches_prefix(rest, &["r6", "tweaks"])
            || matches_prefix(rest, &["r6", "config"])
            || matches_prefix(rest, &["red4ext"])
            || matches_prefix(rest, &["bin", "x64", "plugins"])
            || matches_prefix(rest, &["engine", "config"])
            || matches_prefix(rest, &["engine", "tools"])
            || is_known_bin_loader(rest)
            || matches_prefix(rest, &["mods"]);
        if recognized {
            return Some(rest.join("/"));
        }
    }
    None
}

fn is_known_bin_loader(value: &[&str]) -> bool {
    if value.len() != 3
        || !value[0].eq_ignore_ascii_case("bin")
        || !value[1].eq_ignore_ascii_case("x64")
    {
        return false;
    }
    matches!(
        value[2].to_ascii_lowercase().as_str(),
        "global.ini" | "version.dll" | "winmm.dll" | "dinput8.dll" | "d3d11.dll" | "dxgi.dll"
    )
}

fn matches_prefix(value: &[&str], prefix: &[&str]) -> bool {
    value.len() > prefix.len()
        && value
            .iter()
            .zip(prefix)
            .all(|(value, expected)| value.eq_ignore_ascii_case(expected))
}

fn cp77_kind(destination: &str) -> &'static str {
    let lower = destination.to_ascii_lowercase();
    if lower.starts_with("archive/pc/mod/") {
        "archive"
    } else if lower == "bin/x64/global.ini"
        || lower == "bin/x64/version.dll"
        || lower.starts_with("bin/x64/plugins/cyber_engine_tweaks")
    {
        "cet"
    } else if lower == "bin/x64/winmm.dll" || lower.starts_with("red4ext/") {
        "red4ext"
    } else if lower.starts_with("bin/x64/plugins/") || lower.starts_with("bin/x64/") {
        "native-loader"
    } else if lower.starts_with("r6/tweaks/") {
        "tweakxl"
    } else if lower.starts_with("r6/scripts/") {
        "redscript"
    } else if lower.starts_with("r6/config/") || lower.starts_with("engine/config/") {
        "config"
    } else if lower.starts_with("engine/tools/") {
        "redscript-tool"
    } else if lower.starts_with("mods/") {
        "redmod"
    } else {
        "other"
    }
}

fn sha256(path: &Path) -> Result<String> {
    let mut file = BufReader::new(File::open(path)?);
    let mut digest = Sha256::new();
    let mut buffer = [0_u8; 128 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    Ok(format!("{:x}", digest.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;
    use zip::{ZipWriter, write::SimpleFileOptions};

    #[test]
    fn manual_mapping_is_validated_and_used_by_extraction() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("flat.zip");
        let mut zip = ZipWriter::new(File::create(&path).unwrap());
        for name in ["flat.archive", "README.txt"] {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(b"payload").unwrap();
        }
        zip.finish().unwrap();
        let mapping = |destination: &str| ArchiveMapping {
            source_path: "flat.archive".into(),
            destination: destination.into(),
        };
        let mappings = [mapping("archive/pc/mod/flat.archive")];
        let preview = preview_archive_mapped(&path, &mappings).unwrap();
        assert_eq!(preview.recognized_count, 1);
        let target = temp.path().join("staged");
        let extracted = extract_archive_mapped_with_progress(
            &path,
            &target,
            &preview.sha256,
            &mappings,
            |_, _, _| Ok(()),
        )
        .unwrap();
        assert_eq!(
            extracted.files[0].destination,
            "archive/pc/mod/flat.archive"
        );
        assert_eq!(
            fs::read(target.join("archive/pc/mod/flat.archive")).unwrap(),
            b"payload"
        );
        assert!(!target.join("README.txt").exists());
        for bad in [
            "../escape",
            "/tmp/escape",
            "bin/x64/Cyberpunk2077.exe",
            "wrapper/r6/scripts/test.reds",
            "r6/scripts/../config.ini",
            "r6//scripts/test.reds",
        ] {
            assert!(
                preview_archive_mapped(&path, &[mapping(bad)]).is_err(),
                "{bad}"
            );
        }
        let mut collision = mappings.to_vec();
        collision.push(ArchiveMapping {
            source_path: "README.txt".into(),
            destination: "ARCHIVE/PC/MOD/FLAT.ARCHIVE".into(),
        });
        assert!(preview_archive_mapped(&path, &collision).is_err());
        collision[1].destination = "archive/pc/mod/flat.archive/child".into();
        assert!(preview_archive_mapped(&path, &collision).is_err());
        assert!(
            preview_archive_mapped(&path, &[mappings[0].clone(), mappings[0].clone()]).is_err()
        );
        assert!(
            preview_archive_mapped(
                &path,
                &[ArchiveMapping {
                    source_path: "missing".into(),
                    destination: "r6/scripts/test.reds".into()
                }]
            )
            .is_err()
        );
        assert!(
            !preview_archive_mapped(&path, &[mapping("")])
                .unwrap()
                .can_import
        );
        assert!(
            extract_archive_mapped_with_progress(
                &path,
                &temp.path().join("changed"),
                "wrong hash",
                &mappings,
                |_, _, _| Ok(())
            )
            .is_err()
        );
    }

    // Minimal stored RAR4 fixture, generated here without redistributing a mod.
    fn stored_rar(path: &Path, entries: &[(&str, &[u8], u32)]) {
        fn header(kind: u8, flags: u16, body: &[u8]) -> Vec<u8> {
            let mut bytes = vec![kind];
            bytes.extend(flags.to_le_bytes());
            bytes.extend(((7 + body.len()) as u16).to_le_bytes());
            bytes.extend(body);
            let mut result = (crc32fast::hash(&bytes) as u16).to_le_bytes().to_vec();
            result.extend(bytes);
            result
        }
        let mut bytes = b"Rar!\x1a\x07\x00".to_vec();
        bytes.extend(header(0x73, 0, &[0; 6]));
        for (name, data, mode) in entries {
            let mut body = Vec::new();
            body.extend((data.len() as u32).to_le_bytes());
            body.extend((data.len() as u32).to_le_bytes());
            body.push(3); // Unix attributes.
            body.extend(crc32fast::hash(data).to_le_bytes());
            body.extend(0_u32.to_le_bytes());
            body.extend([20, 0x30]); // RAR 2.0, stored (uncompressed).
            body.extend((name.len() as u16).to_le_bytes());
            body.extend(mode.to_le_bytes());
            body.extend(name.as_bytes());
            bytes.extend(header(0x74, 0x8000, &body));
            bytes.extend(*data);
        }
        bytes.extend(header(0x7b, 0, &[]));
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn previews_and_extracts_rar_redmod_payload_with_progress() {
        let temp = TempDir::new().unwrap();
        let archive = temp.path().join("mod.RAR");
        stored_rar(
            &archive,
            &[
                (
                    "Release/mods/Test/info.json",
                    b"{\"name\":\"Test\"}",
                    libc::S_IFREG | 0o644,
                ),
                (
                    "Release/mods/Test/scripts/test.script",
                    b"script payload",
                    libc::S_IFREG | 0o644,
                ),
                ("README.txt", b"documentation", libc::S_IFREG | 0o644),
            ],
        );
        let preview = preview_archive(&archive).unwrap();
        assert_eq!(preview.format, "rar");
        assert_eq!(preview.recognized_count, 2);
        assert!(preview.can_import);
        let output = temp.path().join("private-store");
        let mut updates = Vec::new();
        let extracted =
            extract_archive_with_progress(&archive, &output, &preview.sha256, |done, total, _| {
                updates.push((done, total));
                Ok(())
            })
            .unwrap();
        assert_eq!(extracted.files.len(), 2);
        assert_eq!(
            fs::read(output.join("mods/Test/scripts/test.script")).unwrap(),
            b"script payload"
        );
        assert!(!output.join("README.txt").exists());
        assert_eq!(
            updates.last(),
            Some(&(preview.unpacked_size, preview.unpacked_size))
        );
        assert_eq!(
            output
                .join("mods/Test/info.json")
                .metadata()
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert!(extract_archive(&archive, &temp.path().join("changed"), "wrong-hash").is_err());
    }

    #[test]
    fn refuses_rar_traversal_links_and_invalid_content() {
        let temp = TempDir::new().unwrap();
        let archive = temp.path().join("unsafe.rar");
        for name in ["../escape", "/absolute/file", "mods/../../escape"] {
            stored_rar(&archive, &[(name, b"payload", libc::S_IFREG | 0o644)]);
            assert!(preview_archive(&archive).is_err(), "accepted {name}");
        }
        stored_rar(
            &archive,
            &[("mods/Test/link", b"/etc/passwd", libc::S_IFLNK | 0o777)],
        );
        assert!(preview_archive(&archive).is_err());
        fs::write(&archive, b"not a rar archive").unwrap();
        assert!(preview_archive(&archive).is_err());
    }

    #[test]
    fn recognizes_standalone_redmod_only_with_metadata_and_payload() {
        let temp = TempDir::new().unwrap();
        let archive_path = temp.path().join("standalone.zip");
        let mut archive = ZipWriter::new(File::create(&archive_path).unwrap());
        for (name, data) in [
            ("Release/Example/info.json", "{\"name\":\"Example\"}"),
            ("Release/Example/scripts/player.script", "script payload"),
            ("Unrelated/info.json", "{}"),
            ("NoMetadata/scripts/player.script", "not a REDmod package"),
        ] {
            archive
                .start_file(name, SimpleFileOptions::default())
                .unwrap();
            archive.write_all(data.as_bytes()).unwrap();
        }
        archive.finish().unwrap();
        let preview = preview_archive(&archive_path).unwrap();
        assert_eq!(preview.recognized_count, 2);
        assert_eq!(
            preview.files[0].destination.as_deref(),
            Some("mods/Example/info.json")
        );
        assert_eq!(
            preview.files[1].destination.as_deref(),
            Some("mods/Example/scripts/player.script")
        );
        assert!(preview.files[2].destination.is_none());
        assert!(preview.files[3].destination.is_none());
        let output = temp.path().join("store");
        let extracted = extract_archive(&archive_path, &output, &preview.sha256).unwrap();
        assert_eq!(extracted.files.len(), 2);
        assert_eq!(
            fs::read(output.join("mods/Example/scripts/player.script")).unwrap(),
            b"script payload"
        );
    }

    #[test]
    fn native_seven_zip_previews_extracts_and_rejects_traversal() {
        let temp = TempDir::new().unwrap();
        let archive = temp.path().join("fixture.7z");
        fs::write(&archive, include_bytes!("../tests/fixtures/redmod.7z")).unwrap();
        let preview = preview_archive(&archive).unwrap();
        assert_eq!(preview.format, "7z");
        assert_eq!(preview.recognized_count, 2);
        let store = temp.path().join("store");
        let extracted = extract_archive(&archive, &store, &preview.sha256).unwrap();
        assert_eq!(extracted.files.len(), 2);
        assert_eq!(
            fs::read(store.join("mods/Fixture/info.json")).unwrap(),
            b"{\"name\":\"Fixture\"}\n"
        );
        fs::write(&archive, include_bytes!("../tests/fixtures/traversal.7z")).unwrap();
        assert!(preview_archive(&archive).is_err());
        assert!(!temp.path().join("mods").exists());
    }

    #[test]
    #[ignore = "set LGM_TEST_RAR to a downloaded archive; extracts only into a temporary directory"]
    fn downloaded_rar_previews_and_extracts_without_installing() {
        let archive = PathBuf::from(std::env::var_os("LGM_TEST_RAR").expect("set LGM_TEST_RAR"));
        let preview = preview_archive(&archive).unwrap();
        assert_eq!(preview.format, "rar");
        assert!(preview.can_import);
        let temp = TempDir::new().unwrap();
        let extracted =
            extract_archive(&archive, &temp.path().join("store"), &preview.sha256).unwrap();
        assert_eq!(extracted.files.len(), preview.recognized_count);
        for file in extracted.files {
            assert_eq!(
                file.size,
                preview
                    .files
                    .iter()
                    .find(|entry| entry.source_path == file.source_path)
                    .unwrap()
                    .size
            );
        }
        eprintln!(
            "7z/RAR verified: {} recognized files, {} unpacked bytes",
            preview.recognized_count, preview.unpacked_size
        );
    }

    #[test]
    fn recognizes_wrapped_cp77_layouts() {
        assert_eq!(
            cp77_destination("CoolMod-1.0/archive/pc/mod/cool.archive").as_deref(),
            Some("archive/pc/mod/cool.archive")
        );
        assert_eq!(
            cp77_destination("release/bin/x64/plugins/cyber_engine_tweaks/mods/a/init.lua")
                .as_deref(),
            Some("bin/x64/plugins/cyber_engine_tweaks/mods/a/init.lua")
        );
        assert!(cp77_destination("README.md").is_none());
    }

    #[test]
    fn recognizes_complete_cet_bootstrap_layout() {
        for path in [
            "bin/x64/global.ini",
            "bin/x64/version.dll",
            "bin/x64/plugins/cyber_engine_tweaks.asi",
            "bin/x64/plugins/cyber_engine_tweaks/cyber_engine_tweaks.dll",
            "bin/x64/plugins/cyber_engine_tweaks/mods/example/init.lua",
        ] {
            assert_eq!(cp77_destination(path).as_deref(), Some(path));
            assert_eq!(cp77_kind(path), "cet");
        }
        assert!(cp77_destination("bin/x64/Cyberpunk2077.exe").is_none());
    }

    #[test]
    fn recognizes_framework_and_configuration_roots() {
        assert_eq!(
            cp77_destination("red4ext/RED4ext.dll").as_deref(),
            Some("red4ext/RED4ext.dll")
        );
        assert_eq!(
            cp77_destination("engine/config/platform/pc/example.ini").as_deref(),
            Some("engine/config/platform/pc/example.ini")
        );
        assert_eq!(
            cp77_destination("r6/config/redUserHints/ArchiveXL.toml").as_deref(),
            Some("r6/config/redUserHints/ArchiveXL.toml")
        );
        assert_eq!(cp77_kind("r6/config/redUserHints/ArchiveXL.toml"), "config");
        assert_eq!(
            cp77_destination("engine/tools/scc_lib.dll").as_deref(),
            Some("engine/tools/scc_lib.dll")
        );
    }

    #[test]
    fn rejects_traversal_and_absolute_paths() {
        assert!(normalize_archive_path("../escape").is_err());
        assert!(normalize_archive_path("/absolute/file").is_err());
        assert_eq!(
            normalize_archive_path("folder\\archive\\pc\\mod\\a.archive").unwrap(),
            "folder/archive/pc/mod/a.archive"
        );
    }

    #[test]
    fn previews_and_extracts_a_zip_into_private_store_layout() {
        let temp = TempDir::new().unwrap();
        let archive_path = temp.path().join("cool-mod.zip");
        let mut archive = ZipWriter::new(File::create(&archive_path).unwrap());
        archive
            .start_file(
                "Cool Mod/archive/pc/mod/cool.archive",
                SimpleFileOptions::default(),
            )
            .unwrap();
        archive.write_all(b"mod payload").unwrap();
        archive
            .start_file("Cool Mod/README.md", SimpleFileOptions::default())
            .unwrap();
        archive.write_all(b"documentation").unwrap();
        archive.finish().unwrap();

        let preview = preview_archive(&archive_path).unwrap();
        assert!(preview.can_import);
        assert_eq!(preview.recognized_count, 1);
        let destination = temp.path().join("store-version");
        let mut updates = Vec::new();
        let extracted = extract_archive_with_progress(
            &archive_path,
            &destination,
            &preview.sha256,
            |completed, total, message| {
                updates.push((completed, total, message.to_owned()));
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(extracted.files.len(), 1);
        assert_eq!(
            fs::read(destination.join("archive/pc/mod/cool.archive")).unwrap(),
            b"mod payload"
        );
        assert!(!destination.join("README.md").exists());
        assert_eq!(updates.last().unwrap().0, preview.unpacked_size);
        assert_eq!(updates.last().unwrap().1, preview.unpacked_size);
        assert!(
            updates
                .iter()
                .any(|update| update.2.contains("cool.archive"))
        );
    }

    #[test]
    fn refuses_zip_symlinks() {
        let temp = TempDir::new().unwrap();
        let archive_path = temp.path().join("link.zip");
        let mut archive = ZipWriter::new(File::create(&archive_path).unwrap());
        archive
            .add_symlink(
                "archive/pc/mod/link.archive",
                "/etc/passwd",
                SimpleFileOptions::default(),
            )
            .unwrap();
        archive.finish().unwrap();
        let error = preview_archive(&archive_path).unwrap_err();
        assert!(error.to_string().contains("link"));
    }
}
