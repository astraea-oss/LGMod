//! Runs one cancellable background Operation and always records how it ended.
use std::{
    future::Future,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow, bail};
use uuid::Uuid;

use crate::database::{Database, StoredOperation};

/// Watchers poll the database, so more frequent writes would not be seen.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);

pub struct Finished {
    pub result_id: String,
    pub message: String,
}

/// What running work uses to report progress and notice cancellation.
#[derive(Clone)]
pub struct Handle {
    database: Arc<Database>,
    id: String,
    written: Option<Instant>,
}

impl Handle {
    #[cfg(test)]
    pub fn fixture(database: Arc<Database>, owner: &str) -> Self {
        let id = Uuid::new_v4().to_string();
        database.create_operation(&id, "fixture", owner).unwrap();
        Self {
            database,
            id,
            written: None,
        }
    }

    #[cfg(test)]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Records progress now.
    pub fn report(&mut self, completed: u64, total: u64, message: &str) -> Result<()> {
        self.check()?;
        self.written = Some(Instant::now());
        self.database
            .update_operation_progress(&self.id, completed, total, message)
    }

    /// For tight loops: does nothing until enough time has passed.
    pub fn tick(&mut self, completed: u64, total: u64, message: &str) -> Result<()> {
        if self
            .written
            .is_some_and(|written| written.elapsed() < PROGRESS_INTERVAL)
        {
            return Ok(());
        }
        self.report(completed, total, message)
    }

    pub fn check(&self) -> Result<()> {
        if self.database.operation_cancel_requested(&self.id)? {
            bail!("Cancelled");
        }
        Ok(())
    }

    /// Drops asynchronous work as soon as cancellation is requested, so a
    /// stalled connection cannot ignore it.
    pub async fn cancellable<T>(&self, work: impl Future<Output = Result<T>>) -> Result<T> {
        let cancelled = async {
            loop {
                if let Err(error) = self.check() {
                    return error;
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        };
        tokio::select! {
            result = work => result,
            error = cancelled => Err(error),
        }
    }
}

/// `owner` is a game, a Minecraft instance, or `lgmod:<name>`; it runs at most
/// one operation of a kind at a time. A result returned by `work` must already
/// be published: a cancellation that arrives later no longer applies to it.
pub fn start<F, Fut>(
    database: Arc<Database>,
    kind: &str,
    owner: &str,
    work: F,
) -> Result<StoredOperation>
where
    F: FnOnce(Handle) -> Fut,
    Fut: Future<Output = Result<Finished>> + Send + 'static,
{
    let id = Uuid::new_v4().to_string();
    let operation = database.create_operation(&id, kind, owner)?;
    // A separate task, so that a panic is recorded as a failure too.
    let task = tokio::spawn(work(Handle {
        database: database.clone(),
        id: id.clone(),
        written: None,
    }));
    tokio::spawn(async move {
        let result = task
            .await
            .unwrap_or_else(|error| Err(anyhow!("The operation stopped unexpectedly: {error}")));
        let recorded = match result {
            Ok(done) => database.complete_operation(&id, &done.result_id, &done.message),
            Err(error) => {
                let cancelled = database.operation_cancel_requested(&id).unwrap_or(false);
                database.fail_operation(&id, &format!("{error:#}"), cancelled)
            }
        };
        if let Err(error) = recorded {
            tracing::warn!(%error, %id, "operation result was not recorded");
        }
    });
    Ok(operation)
}
