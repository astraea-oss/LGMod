//! Many downloads at once: several at a time, each address tried again after a
//! lost connection, with one count of the bytes received.
use std::{
    future::Future,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result};
use tokio::task::JoinSet;

use crate::download::{Checksum, Client, Limit, Refused};

const ATTEMPTS: u32 = 3;
const REPORT_INTERVAL: Duration = Duration::from_millis(200);

/// Bytes received by a whole batch. Clones share one count.
#[derive(Clone, Default)]
pub struct Received(Arc<AtomicU64>);
impl Received {
    /// Like [`Client::file`]. The bytes of a failed attempt do not count.
    pub async fn file(
        &self,
        client: &Client,
        url: &str,
        checksum: &Checksum,
        limit: Limit,
        target: &Path,
    ) -> Result<()> {
        let mut counted = 0;
        let result = client
            .file(url, checksum, limit, target, |bytes| {
                self.0.fetch_add(bytes - counted, Ordering::Relaxed);
                counted = bytes;
                Ok(())
            })
            .await;
        if result.is_err() {
            self.0.fetch_sub(counted, Ordering::Relaxed);
        }
        result
    }
}

/// One file of a batch, which may be available at several addresses.
pub trait Item: Send + Sync + 'static {
    fn addresses(&self) -> usize;
    /// Fetches it from one of its addresses, leaving nothing behind on failure.
    fn fetch(&self, address: usize, received: &Received)
    -> impl Future<Output = Result<()>> + Send;
}

/// Tries every address a few times, since one lost connection among thousands
/// of files must not end the whole batch.
async fn fetch(item: &impl Item, received: &Received) -> Result<()> {
    let mut last = None;
    for attempt in 0..ATTEMPTS {
        let mut hopeless = true;
        for address in 0..item.addresses() {
            let Err(error) = item.fetch(address, received).await else {
                return Ok(());
            };
            hopeless &= error
                .downcast_ref::<Refused>()
                .is_some_and(|refused| refused.status.is_client_error());
            last = Some(error);
        }
        if hopeless || attempt + 1 == ATTEMPTS {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500 << attempt)).await;
    }
    Err(last.context("No download address")?)
}

/// `finished` gets each item with its result, in the order they end; `report`
/// gets the number of finished items and the received bytes. An error from
/// either stops the rest, as does dropping the future.
pub async fn run<T: Item>(
    items: Vec<T>,
    parallel: usize,
    mut finished: impl FnMut(T, Result<()>) -> Result<()>,
    mut report: impl FnMut(usize, u64) -> Result<()>,
) -> Result<()> {
    let count = items.len();
    let received = Received::default();
    let mut waiting = items.into_iter();
    // Dropping the set stops the downloads and removes their partial files.
    let mut running = JoinSet::new();
    let mut done = 0;
    let mut timer = tokio::time::interval(REPORT_INTERVAL);
    while done < count {
        while running.len() < parallel
            && let Some(item) = waiting.next()
        {
            let received = received.clone();
            running.spawn(async move {
                let result = fetch(&item, &received).await;
                (item, result)
            });
        }
        tokio::select! {
            Some(next) = running.join_next() => {
                let (item, result) = next?;
                finished(item, result)?;
                done += 1;
            }
            _ = timer.tick() => {}
        }
        report(done, received.0.load(Ordering::Relaxed))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::download::tests::{Reply, Server};

    struct File {
        client: Client,
        urls: Vec<String>,
        target: std::path::PathBuf,
    }
    impl Item for File {
        fn addresses(&self) -> usize {
            self.urls.len()
        }
        async fn fetch(&self, address: usize, received: &Received) -> Result<()> {
            received
                .file(
                    &self.client,
                    &self.urls[address],
                    &Checksum::Unpublished,
                    Limit::Exactly(4),
                    &self.target,
                )
                .await
        }
    }

    #[tokio::test]
    async fn each_file_is_tried_at_every_address_and_only_kept_bytes_count() {
        let server = Server::start();
        let good = server.reply("/good", Reply::ok("1234"));
        let short = server.reply("/short", Reply::ok("123"));
        let gone = format!("{}/gone", server.endpoint);
        let temp = tempfile::tempdir().unwrap();
        let file = |name: &str, urls: &[&String]| File {
            client: Client::loopback(),
            urls: urls.iter().map(|url| url.to_string()).collect(),
            target: temp.path().join(name),
        };
        let items = vec![
            file("second", &[&gone, &good]),
            file("retried", &[&short, &good]),
            file("missing", &[&gone]),
        ];
        let mut failed = vec![];
        let mut last = (0, 0);
        run(
            items,
            2,
            |item, result| {
                match result {
                    Ok(()) => assert_eq!(std::fs::read(&item.target)?, b"1234"),
                    Err(_) => failed.push(item.target),
                }
                Ok(())
            },
            |done, bytes| {
                last = (done, bytes);
                Ok(())
            },
        )
        .await
        .unwrap();
        assert_eq!(failed, [temp.path().join("missing")]);
        assert_eq!(last, (3, 8));
        // A file that is not there is not asked for again.
        let requests = server.requests();
        assert_eq!(requests.iter().filter(|path| *path == "/gone").count(), 2);
    }

    #[tokio::test]
    async fn a_lost_connection_is_tried_again_and_a_refusal_to_go_on_stops_the_batch() {
        let server = Server::start();
        let broken = server.reply("/short", Reply::ok("123"));
        let temp = tempfile::tempdir().unwrap();
        let items = || {
            vec![File {
                client: Client::loopback(),
                urls: vec![broken.clone()],
                target: temp.path().join("file"),
            }]
        };
        let error = run(items(), 1, |_, result| result, |_, _| Ok(()))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("incomplete"), "{error:#}");
        assert_eq!(server.requests().len(), ATTEMPTS as usize);
        let stopped = run(items(), 1, |_, result| result, |_, _| anyhow::bail!("stop")).await;
        assert_eq!(stopped.unwrap_err().to_string(), "stop");
        assert!(!temp.path().join("file").exists());
    }
}
