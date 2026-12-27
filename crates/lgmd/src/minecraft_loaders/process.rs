//! Runs one step of a loader's installer: a third-party program that can hang,
//! print without end or start others. Nothing it starts outlives this call.
use crate::operations::Handle;
use anyhow::{Context, Result};
use std::{
    collections::VecDeque,
    io::Read,
    process::{Command, ExitStatus, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};

/// Some steps print tens of thousands of lines; the end tells what went wrong.
const OUTPUT_LIMIT: usize = 256 << 10;

pub struct Ended {
    /// `None` when the time limit ended it.
    pub status: Option<ExitStatus>,
    /// The end of what it printed.
    pub output: String,
}

/// A process group, killed when this is dropped.
struct Group(i32);
impl Group {
    fn kill(&self) {
        unsafe { libc::kill(-self.0, libc::SIGKILL) };
    }
}
impl Drop for Group {
    fn drop(&mut self) {
        self.kill();
    }
}

pub async fn run(handle: &Handle, mut command: Command, limit: Duration) -> Result<Ended> {
    use std::os::unix::process::CommandExt;
    let (mut reader, writer) = std::io::pipe()?;
    command
        .stdin(Stdio::null())
        .stdout(writer.try_clone()?)
        .stderr(writer)
        .process_group(0);
    let mut command = tokio::process::Command::from(command);
    let mut child = command.kill_on_drop(true).spawn()?;
    // It holds the pipe open for writing.
    drop(command);
    let group = Group(child.id().context("The process ended at once")? as i32);
    let kept = Arc::new(Mutex::new(VecDeque::<u8>::new()));
    let reading = tokio::task::spawn_blocking({
        let kept = kept.clone();
        move || {
            let mut buffer = [0; 16 << 10];
            while let Ok(count @ 1..) = reader.read(&mut buffer) {
                let mut kept = kept.lock().unwrap();
                kept.extend(&buffer[..count]);
                let excess = kept.len().saturating_sub(OUTPUT_LIMIT);
                kept.drain(..excess);
            }
        }
    });
    let status = handle
        .cancellable(async {
            match tokio::time::timeout(limit, child.wait()).await {
                Ok(status) => Ok(Some(status?)),
                Err(_) => Ok(None),
            }
        })
        .await;
    group.kill();
    // Callers delete its files next.
    let _ = child.wait().await;
    let _ = tokio::time::timeout(Duration::from_secs(2), reading).await;
    let output = kept.lock().unwrap().iter().copied().collect::<Vec<_>>();
    Ok(Ended {
        status: status?,
        output: String::from_utf8_lossy(&output).into_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::minecraft_workspace::tests::setup;
    use std::time::Instant;

    fn shell(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    #[tokio::test]
    async fn only_the_end_of_endless_output_is_kept() {
        let (_temp, _paths, database, _) = setup();
        let handle = Handle::fixture(database.into(), "lgmod:process");
        let script = "yes a rather long line of output | head -n 100000; echo the end >&2; exit 3";
        let ended = run(&handle, shell(script), Duration::from_secs(60))
            .await
            .unwrap();
        assert_eq!(ended.status.unwrap().code(), Some(3));
        assert!(ended.output.ends_with("the end\n"));
        assert!(ended.output.len() <= OUTPUT_LIMIT);
    }

    #[tokio::test]
    async fn the_time_limit_also_ends_what_the_program_started() {
        let (temp, _paths, database, _) = setup();
        let handle = Handle::fixture(database.into(), "lgmod:process");
        let mark = temp.path().join("mark");
        let script = format!("(sleep 1; touch '{}') & sleep 60", mark.display());
        let began = Instant::now();
        let ended = run(&handle, shell(&script), Duration::from_millis(200))
            .await
            .unwrap();
        assert!(ended.status.is_none() && began.elapsed() < Duration::from_secs(1));
        tokio::time::sleep(Duration::from_millis(1200)).await;
        assert!(!mark.exists());
    }
}
