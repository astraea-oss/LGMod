//! Removes tokens from one log of any practical size, packed or not. The file is
//! read in pieces, and replaced only when something in it had to change.
use anyhow::{Context, Result, bail, ensure};
use flate2::{Compression, read::MultiGzDecoder, write::GzEncoder};
use lgm_core::{credentials::Redactor, minecraft::plain_file};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, BufWriter, Read, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
};

/// Of the text, so also what a packed log may unpack to.
pub const TEXT_LIMIT: u64 = 4 << 30;
const PIECE: usize = 1 << 20;
/// A longer line cannot be split without the risk of splitting a token.
const LINE_LIMIT: usize = 16 << 20;

pub fn redact_file(path: &Path, redactor: &Redactor) -> Result<()> {
    if !clean(path, redactor, &mut io::sink())? {
        return Ok(());
    }
    let name = path.file_name().context("Invalid log name")?;
    let temporary = path.with_file_name(format!(".{}.lgmod", name.to_string_lossy()));
    // Left behind by an interrupted attempt.
    let _ = fs::remove_file(&temporary);
    let metadata = path.symlink_metadata()?;
    let result = (|| -> Result<()> {
        let output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        let mut output = BufWriter::new(output);
        if packed(path) {
            let mut encoder = GzEncoder::new(&mut output, Compression::default());
            clean(path, redactor, &mut encoder)?;
            encoder.finish()?;
        } else {
            clean(path, redactor, &mut output)?;
        }
        let output = output.into_inner().map_err(|error| error.into_error())?;
        output.set_permissions(fs::Permissions::from_mode(
            metadata.permissions().mode() & 0o777,
        ))?;
        output.set_modified(metadata.modified()?)?;
        output.sync_all()?;
        fs::rename(&temporary, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn packed(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "gz")
}

/// Copies the text without its tokens. True when it had any.
fn clean(path: &Path, redactor: &Redactor, output: &mut dyn Write) -> Result<bool> {
    let file: File = plain_file(path, TEXT_LIMIT).context("it is not a plain file up to 4 GB")?;
    let input: Box<dyn Read> = if packed(path) {
        Box::new(MultiGzDecoder::new(BufReader::new(file)))
    } else {
        Box::new(file)
    };
    let mut input = BufReader::with_capacity(PIECE, input);
    let mut waiting: Vec<u8> = Vec::new();
    let mut total = 0;
    let mut changed = false;
    loop {
        let read = input.fill_buf()?;
        let count = read.len();
        waiting.extend_from_slice(read);
        input.consume(count);
        total += count as u64;
        ensure!(total <= TEXT_LIMIT, "it is longer than 4 GB");
        let ready = if count == 0 {
            waiting.len()
        } else {
            match separable(&waiting, redactor) {
                0 if waiting.len() > LINE_LIMIT => bail!("it has a line that is too long to check"),
                ready => ready,
            }
        };
        let cleaned = redact(&waiting[..ready], redactor);
        changed |= cleaned != waiting[..ready];
        output.write_all(&cleaned)?;
        waiting.drain(..ready);
        if count == 0 {
            return Ok(changed);
        }
    }
}

/// How much of the beginning can be checked without knowing the rest: up to a
/// line break where no `--accessToken` still waits for its value.
fn separable(text: &[u8], redactor: &Redactor) -> usize {
    let mut end = text.len();
    while let Some(at) = text[..end].iter().rposition(|byte| *byte == b'\n') {
        let before = text[..at].trim_ascii_end();
        let line = before
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |at| at + 1);
        let line = redactor.redact(&String::from_utf8_lossy(&before[line..]));
        let continued = format!("{line}\nvalue");
        if redactor.redact(&continued) == continued {
            return at + 1;
        }
        end = at;
    }
    0
}

fn redact(bytes: &[u8], redactor: &Redactor) -> Vec<u8> {
    match std::str::from_utf8(bytes) {
        Ok(text) => redactor.redact(text).into_bytes(),
        // Another encoding, where only lines with a token may change.
        Err(_) => bytes
            .split_inclusive(|byte| *byte == b'\n')
            .flat_map(|line| {
                let text = String::from_utf8_lossy(line);
                let cleaned = redactor.redact(&text);
                if cleaned == text {
                    line.to_vec()
                } else {
                    cleaned.into_bytes()
                }
            })
            .collect(),
    }
}
