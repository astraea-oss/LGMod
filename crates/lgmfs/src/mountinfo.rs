use std::{fs, path::Path};

use anyhow::{Context, Result, bail};

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct MountIdentity {
    pub mount_id: u64,
    pub mount_point: String,
    pub filesystem_type: String,
    pub source: String,
}

pub fn identity_for(path: &Path) -> Result<Option<MountIdentity>> {
    let expected = escape_mountinfo_path(path);
    let contents = fs::read_to_string("/proc/self/mountinfo").context("read mountinfo")?;
    for line in contents.lines() {
        let Some((before, after)) = line.split_once(" - ") else {
            continue;
        };
        let fields: Vec<_> = before.split_ascii_whitespace().collect();
        let after_fields: Vec<_> = after.split_ascii_whitespace().collect();
        if fields.len() >= 5 && after_fields.len() >= 2 && fields[4] == expected {
            return Ok(Some(MountIdentity {
                mount_id: fields[0].parse().context("parse mount ID")?,
                mount_point: unescape_mountinfo(fields[4])?,
                filesystem_type: after_fields[0].to_owned(),
                source: after_fields[1].to_owned(),
            }));
        }
    }
    Ok(None)
}

pub fn verify_lgm_mount(path: &Path, session_id: &str, token: &str) -> Result<MountIdentity> {
    let identity = identity_for(path)?.ok_or_else(|| anyhow::anyhow!("path is not mounted"))?;
    let expected_source = format!("lgmod:{session_id}:{token}");
    if !identity.filesystem_type.starts_with("fuse") || identity.source != expected_source {
        bail!(
            "mount identity mismatch: expected source {expected_source}, found {} ({})",
            identity.source,
            identity.filesystem_type
        );
    }
    Ok(identity)
}

fn escape_mountinfo_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "\\134")
        .replace(' ', "\\040")
        .replace('\t', "\\011")
        .replace('\n', "\\012")
}

fn unescape_mountinfo(value: &str) -> Result<String> {
    let bytes = value.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            if i + 3 >= bytes.len() {
                bail!("invalid mountinfo escape");
            }
            let digits = &value[i + 1..i + 4];
            let byte = u8::from_str_radix(digits, 8).context("invalid mountinfo octal escape")?;
            output.push(byte);
            i += 4;
        } else {
            output.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(output).context("mount point is not UTF-8")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mountinfo_escaping_round_trips() {
        let path = Path::new("/tmp/a path\\with-tab\t");
        let escaped = escape_mountinfo_path(path);
        assert_eq!(
            unescape_mountinfo(&escaped).unwrap(),
            path.to_string_lossy()
        );
    }
}
