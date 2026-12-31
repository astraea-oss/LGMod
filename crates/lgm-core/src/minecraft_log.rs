//! The game's console output: turning Mojang's log format into text, and the
//! bounded log that a session writes while the desktop reads it.
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

/// Mojang's log configuration prints each entry as several lines of XML. Other
/// output, such as Java's own messages, passes through unchanged.
#[derive(Default)]
pub struct LogText {
    event: Option<Event>,
}
#[derive(Default)]
struct Event {
    level: String,
    thread: String,
    milliseconds: i64,
    text: String,
    /// Inside a message or stack trace that has not ended yet.
    open: bool,
}

fn attribute(line: &str, name: &str) -> Option<String> {
    let (_, value) = line.split_once(&format!(" {name}=\""))?;
    let (value, _) = value.split_once('"')?;
    Some(
        value
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&amp;", "&"),
    )
}

impl LogText {
    /// Takes one line without its line break. Returns text once complete.
    pub fn line(&mut self, line: &str) -> Option<String> {
        let trimmed = line.trim();
        let Some(event) = &mut self.event else {
            if !trimmed.starts_with("<log4j:Event ") {
                return Some(line.to_owned());
            }
            self.event = Some(Event {
                level: attribute(trimmed, "level").unwrap_or_default(),
                thread: attribute(trimmed, "thread").unwrap_or_default(),
                milliseconds: attribute(trimmed, "timestamp")
                    .and_then(|value| value.parse().ok())
                    .unwrap_or_default(),
                ..Default::default()
            });
            return None;
        };
        if !event.open {
            if trimmed == "</log4j:Event>" {
                return self.finish();
            }
            if !trimmed.starts_with("<log4j:Message>") && !trimmed.starts_with("<log4j:Throwable>")
            {
                return None;
            }
        }
        let mut content = line;
        if !event.open {
            content = content
                .split_once("<![CDATA[")
                .map_or("", |(_, content)| content);
            event.open = true;
            if !event.text.is_empty() {
                event.text.push('\n');
            }
        } else {
            event.text.push('\n');
        }
        for end in ["]]></log4j:Message>", "]]></log4j:Throwable>"] {
            if let Some(body) = content.trim_end().strip_suffix(end) {
                content = body;
                event.open = false;
            }
        }
        // How log4j writes "]]>" inside such a section.
        event
            .text
            .push_str(&content.replace("]]>]]&gt;<![CDATA[", "]]>"));
        // Never hold more than a very long stack trace back.
        if event.text.len() > 1 << 20 {
            return self.finish();
        }
        None
    }

    /// What is left when the game ends in the middle of an entry.
    pub fn finish(&mut self) -> Option<String> {
        let event = self.event.take()?;
        let text = event.text.trim_end();
        Some(format!(
            "[{}] [{}/{}]: {text}",
            clock(event.milliseconds),
            event.thread,
            event.level
        ))
    }
}

fn clock(milliseconds: i64) -> String {
    let seconds: libc::time_t = milliseconds / 1000;
    let mut time: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&seconds, &mut time) }.is_null() {
        return "--:--:--".into();
    }
    format!("{:02}:{:02}:{:02}", time.tm_hour, time.tm_min, time.tm_sec)
}

const PREFIX: &str = "game-";
const SUFFIX: &str = ".log";
/// Two segments are kept, so the end of a very noisy session is never lost.
const SEGMENT: u64 = 8 << 20;

/// The log is a series of files named after the position of their first byte.
/// Readers follow it by position and need no other state.
fn segments(directory: &Path) -> Result<Vec<(u64, PathBuf)>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if let Some(start) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.strip_prefix(PREFIX)?.strip_suffix(SUFFIX))
            .and_then(|start| start.parse().ok())
        {
            found.push((start, entry.path()));
        }
    }
    found.sort();
    Ok(found)
}

pub struct LogWriter {
    directory: PathBuf,
    segment: u64,
    file: File,
    position: u64,
    started: u64,
}
impl LogWriter {
    pub fn create(directory: &Path) -> Result<Self> {
        Self::with_segment(directory, SEGMENT)
    }
    fn with_segment(directory: &Path, segment: u64) -> Result<Self> {
        Ok(Self {
            directory: directory.to_owned(),
            segment,
            file: Self::open(directory, 0)?,
            position: 0,
            started: 0,
        })
    }
    fn open(directory: &Path, start: u64) -> Result<File> {
        OpenOptions::new()
            .create_new(true)
            .append(true)
            .mode(0o600)
            .open(directory.join(format!("{PREFIX}{start:020}{SUFFIX}")))
            .context("create the game log")
    }
    /// `text` must be redacted already.
    pub fn line(&mut self, text: &str) -> Result<()> {
        if self.position - self.started >= self.segment {
            self.file = Self::open(&self.directory, self.position)?;
            self.started = self.position;
            let old = segments(&self.directory)?;
            for (_, path) in old.iter().rev().skip(2) {
                fs::remove_file(path)?;
            }
        }
        let line = format!("{text}\n");
        self.file.write_all(line.as_bytes())?;
        self.position += line.len() as u64;
        Ok(())
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct Excerpt {
    /// Later than requested when older output was dropped.
    pub start: u64,
    pub end: u64,
    pub text: String,
}

/// Reads whole lines from `position` on, at most about `limit` bytes. `None`
/// starts near the end. An excerpt that ends where it starts means there is
/// nothing new.
pub fn read_log(directory: &Path, position: Option<u64>, limit: u64) -> Result<Excerpt> {
    let segments = segments(directory)?;
    let Some((oldest, _)) = segments.first() else {
        return Ok(Excerpt {
            start: 0,
            end: 0,
            text: String::new(),
        });
    };
    let mut lengths = Vec::new();
    for (start, path) in &segments {
        let metadata = path.symlink_metadata()?;
        ensure!(metadata.is_file(), "The game log is not a regular file");
        lengths.push(start + metadata.len());
    }
    let total = *lengths.last().context("The game log is empty")?;
    let wanted = position.unwrap_or_else(|| total.saturating_sub(limit));
    let start = wanted.clamp(*oldest, total);
    let index = segments
        .iter()
        .rposition(|(first, _)| *first <= start)
        .unwrap_or(0);
    let (first, path) = &segments[index];
    let mut bytes = Vec::new();
    let mut file = crate::minecraft::plain_file(path, u64::MAX)?;
    file.seek(SeekFrom::Start(start - first))?;
    file.take(limit).read_to_end(&mut bytes)?;
    // A guessed start is rarely the start of a line.
    let skipped = if position.is_none() && start > *first {
        bytes.iter().position(|b| *b == b'\n').map_or(0, |n| n + 1)
    } else {
        0
    };
    if skipped > 0 && skipped == bytes.len() && index + 1 < segments.len() {
        // Only the end of a line was left here: start at the next segment.
        return read_log(directory, Some(segments[index + 1].0), limit);
    }
    let complete = bytes.iter().rposition(|b| *b == b'\n').map_or(
        if bytes.len() as u64 == limit {
            bytes.len()
        } else {
            skipped
        },
        |n| n + 1,
    );
    let start = start + skipped as u64;
    let mut end = start + (complete - skipped) as u64;
    // Nothing more comes in a finished segment.
    if end == start && end == lengths[index] && index + 1 < segments.len() {
        end = segments[index + 1].0;
    }
    Ok(Excerpt {
        start,
        end,
        text: String::from_utf8_lossy(&bytes[skipped..complete]).into_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(input: &str) -> Vec<String> {
        let mut log = LogText::default();
        let mut lines = input
            .lines()
            .filter_map(|l| log.line(l))
            .collect::<Vec<_>>();
        lines.extend(log.finish());
        lines
    }

    #[test]
    fn mojangs_xml_becomes_readable_and_other_lines_stay() {
        let midnight = clock(1_724_000_000_123);
        let output = text(concat!(
            "OpenJDK warning: something\n",
            "<log4j:Event logger=\"net.minecraft.client.Minecraft\" timestamp=\"1724000000123\" level=\"INFO\" thread=\"Render &lt;thread&gt;\">\n",
            "  <log4j:Message><![CDATA[Setting user: Steve]]></log4j:Message>\n",
            "</log4j:Event>\n",
            "\n",
            "<log4j:Event logger=\"x\" timestamp=\"1724000000123\" level=\"ERROR\" thread=\"main\">\r\n",
            "  <log4j:Message><![CDATA[Two\n",
            "  lines ]]>]]&gt;<![CDATA[ here]]></log4j:Message>\n",
            "  <log4j:Throwable><![CDATA[java.lang.Error: broken\n",
            "\tat example.Main\n",
            "]]></log4j:Throwable>\n",
            "</log4j:Event>\n",
        ));
        assert_eq!(
            output,
            [
                "OpenJDK warning: something".to_owned(),
                format!("[{midnight}] [Render <thread>/INFO]: Setting user: Steve"),
                String::new(),
                format!(
                    "[{midnight}] [main/ERROR]: Two\n  lines ]]> here\njava.lang.Error: broken\n\tat example.Main"
                ),
            ]
        );
    }

    #[test]
    fn an_entry_cut_off_by_a_crash_is_still_shown() {
        let output = text(
            "<log4j:Event logger=\"x\" timestamp=\"0\" level=\"FATAL\" thread=\"main\">\n  <log4j:Message><![CDATA[half",
        );
        assert_eq!(output.len(), 1);
        assert!(output[0].ends_with("[main/FATAL]: half"), "{}", output[0]);
    }

    fn follow(directory: &Path, mut position: u64, limit: u64) -> (String, u64) {
        let mut text = String::new();
        loop {
            let excerpt = read_log(directory, Some(position), limit).unwrap();
            text.push_str(&excerpt.text);
            if excerpt.end == position {
                return (text, position);
            }
            position = excerpt.end;
        }
    }

    #[test]
    fn a_reader_follows_the_log_across_segments_without_gaps() {
        let temp = tempfile::tempdir().unwrap();
        let mut log = LogWriter::with_segment(temp.path(), 40).unwrap();
        let mut position = 0;
        let mut seen = String::new();
        let mut written = String::new();
        for number in 0..20 {
            let line = format!("line number {number}");
            log.line(&line).unwrap();
            written.push_str(&line);
            written.push('\n');
            let (text, next) = follow(temp.path(), position, 32);
            seen.push_str(&text);
            position = next;
        }
        assert_eq!(seen, written);
        assert_eq!(segments(temp.path()).unwrap().len(), 2);
        // Someone who starts late gets what is left, and is told where it starts.
        let late = read_log(temp.path(), Some(0), 1000).unwrap();
        assert!(late.start > 0 && late.text.starts_with("line number"));
        let tail = read_log(temp.path(), None, 40).unwrap();
        let (rest, end) = follow(temp.path(), tail.start, 40);
        assert!(tail.text.starts_with("line number") && rest.ends_with("number 19\n"));
        assert_eq!(end, position);
        // A line longer than the limit cannot stop a reader.
        log.line(&"x".repeat(100)).unwrap();
        let (long, _) = follow(temp.path(), position, 32);
        assert_eq!(long.len(), 101);
    }

    #[test]
    fn an_unfinished_line_waits_and_a_missing_log_is_empty() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(read_log(temp.path(), None, 100).unwrap().text, "");
        let mut log = LogWriter::create(temp.path()).unwrap();
        log.line("done").unwrap();
        log.file.write_all(b"half").unwrap();
        let excerpt = read_log(temp.path(), Some(0), 100).unwrap();
        assert_eq!((excerpt.text.as_str(), excerpt.end), ("done\n", 5));
        assert_eq!(read_log(temp.path(), Some(5), 100).unwrap().end, 5);
    }
}
