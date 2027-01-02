//! One cancellable download job per granted server session, away from rendering.

use crate::{
    bundle::VerifiedBundle, cache::BundleCache, negotiation::VerifiedOffer,
    policy::MAX_EXPANDED_BYTES,
};
use anyhow::{Result, ensure};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
};
use tokio::sync::watch;

pub struct Download {
    cancel: watch::Sender<bool>,
    received: Arc<AtomicU64>,
    result: std::sync::Mutex<mpsc::Receiver<Result<Vec<VerifiedBundle>>>>,
}

impl Download {
    /// Sequential downloads bound aggregate connections, archive bytes and expanded data.
    pub fn start(offer: VerifiedOffer, cache_root: PathBuf) -> Result<Self> {
        let (cancel, mut cancelled) = watch::channel(false);
        let (sender, result) = mpsc::sync_channel(1);
        let received = Arc::new(AtomicU64::new(0));
        let progress = Arc::clone(&received);
        std::thread::Builder::new()
            .name("experience-download".into())
            .spawn(move || {
                let work = (|| -> Result<Vec<VerifiedBundle>> {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()?;
                    runtime.block_on(async {
                        let cache = BundleCache::open_wait(
                            &cache_root,
                            &mut cancelled,
                            tokio::time::Instant::now() + std::time::Duration::from_secs(30),
                        )
                        .await?;
                        let mut bundles = Vec::new();
                        let mut expanded = 0u64;
                        for package in &offer.offer.packages {
                            ensure!(!*cancelled.borrow(), "download cancelled");
                            let bytes = if let Some(bytes) = cache.read(&package.digest)? {
                                progress.fetch_add(bytes.len() as u64, Ordering::Relaxed);
                                bytes
                            } else {
                                let download = crate::fetch::fetch(
                                    &package.url,
                                    &offer.offer.scope.origins,
                                    package.bytes as usize,
                                    None,
                                    |bytes| {
                                        progress.fetch_add(bytes as u64, Ordering::Relaxed);
                                    },
                                );
                                let bytes = tokio::select! {
                                    biased;
                                    _ = cancelled.changed() => anyhow::bail!("download cancelled"),
                                    result = download => result?,
                                };
                                ensure!(!*cancelled.borrow(), "download cancelled");
                                cache.publish(&package.digest, &bytes)?;
                                bytes
                            };
                            let bundle = VerifiedBundle::read(
                                &bytes,
                                package,
                                &offer.offer.scope,
                                MAX_EXPANDED_BYTES - expanded,
                            )?;
                            expanded = expanded
                                .checked_add(bundle.expanded_bytes())
                                .ok_or_else(|| anyhow::anyhow!("expanded size overflow"))?;
                            ensure!(
                                expanded <= MAX_EXPANDED_BYTES,
                                "aggregate assets exceed limit"
                            );
                            bundles.push(bundle);
                        }
                        Ok(bundles)
                    })
                })();
                let _ = sender.send(work);
            })?;
        Ok(Self {
            cancel,
            received,
            result: std::sync::Mutex::new(result),
        })
    }

    /// Bytes of the offer's bundles that are here, whether downloaded or already cached.
    pub fn received(&self) -> u64 {
        self.received.load(Ordering::Relaxed)
    }

    /// Polls without waiting on network, hashing or archive decoding.
    pub fn poll(&self) -> Option<Result<Vec<VerifiedBundle>>> {
        match self.result.lock().ok()?.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err(anyhow::anyhow!("download worker stopped")))
            }
        }
    }
}

impl Drop for Download {
    /// Cancels the current request; late results cannot reach a replacement session.
    fn drop(&mut self) {
        let _ = self.cancel.send(true);
    }
}
