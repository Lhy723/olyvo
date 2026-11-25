use super::{CatalogEvent, InsightsAnswer, InsightsService};
use crate::{
    infra::async_signal::{AsyncSignal, NotifySender},
    models::index_model::IndexFailure,
};
use olyvo_catalog::{CancelToken, CatalogErrorKind, SearchOptions};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
};

pub(super) enum Query {
    Search {
        request: u64,
        query: String,
        cancel: CancelToken,
    },
    Recent {
        request: u64,
        limit: usize,
        cancel: CancelToken,
    },
    Shutdown,
}

pub(super) fn spawn(
    query_dir: Option<PathBuf>,
    query_rx: Receiver<Query>,
    query_events: NotifySender<CatalogEvent>,
    reader_lock: Arc<Mutex<()>>,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("olyvo-catalog-query".into())
        .spawn(move || {
            while let Ok(query) = query_rx.recv() {
                let _guard = reader_lock.lock().unwrap_or_else(|e| e.into_inner());
                let open = || {
                    let dir = query_dir.as_deref().ok_or(IndexFailure::NoDataDir)?;
                    olyvo_catalog::CatalogReader::snapshot(dir).map_err(|e| match e.kind() {
                        CatalogErrorKind::Missing => IndexFailure::NotOptedIn,
                        kind => IndexFailure::from_kind(kind),
                    })
                };
                let event = match query {
                    Query::Shutdown => break,
                    Query::Search {
                        request,
                        query,
                        cancel,
                    } if !cancel.is_cancelled() => {
                        let result = open().and_then(|reader| {
                            reader
                                .search(&query, &SearchOptions::with_cancel(cancel))
                                .map_err(|e| IndexFailure::from_kind(e.kind()))
                        });
                        CatalogEvent::SearchFinished { request, result }
                    }
                    Query::Recent {
                        request,
                        limit,
                        cancel,
                    } if !cancel.is_cancelled() => {
                        let result = open().and_then(|reader| {
                            reader
                                .recent_files(limit)
                                .map_err(|e| IndexFailure::from_kind(e.kind()))
                        });
                        CatalogEvent::RecentFinished { request, result }
                    }
                    _ => continue,
                };
                let _ = query_events.send(event);
            }
        })
        .expect("failed to spawn the catalog query worker")
}

impl InsightsService {
    pub(crate) fn new() -> Self {
        let (requests, request_rx) = mpsc::channel::<Sender<InsightsAnswer>>();
        let (signal_tx, signal) = AsyncSignal::pair();
        let worker = thread::Builder::new()
            .name("olyvo-catalog-insights".to_owned())
            .spawn(move || {
                while let Ok(reply) = request_rx.recv() {
                    let _ = reply.send(read_insights_once());
                    // Wake the view even when the answer is a failure: it must
                    // replace the spinner with the honest failure text.
                    signal_tx.notify();
                }
            })
            .expect("failed to spawn the catalog insights worker");
        Self {
            requests,
            signal: Some(signal),
            worker: Some(worker),
        }
    }

    /// Asks for one snapshot. The answer arrives on the returned receiver and
    /// fires the wakeup signal; an answer to a superseded request is dropped
    /// with its receiver.
    pub(crate) fn request(&self) -> Receiver<InsightsAnswer> {
        let (reply, answers) = mpsc::channel();
        let _ = self.requests.send(reply);
        answers
    }

    /// Hands the wakeup receiver to its owner once, for its notify loop.
    pub(crate) fn take_signal(&mut self) -> Option<AsyncSignal> {
        self.signal.take()
    }
}

impl Drop for InsightsService {
    fn drop(&mut self) {
        // Dropping the request channel after this body ends the worker loop. The
        // thread handle is dropped rather than joined so a read in flight never
        // delays a window close.
        drop(self.worker.take());
    }
}

/// Reads one snapshot from the existing local index, off the UI thread.
///
/// [`olyvo_catalog::Catalog::read_insights`] never creates, migrates or writes
/// the database and answers an empty snapshot when the index is missing or the
/// opt-in is off, so a user who never enabled indexing sees an honest empty
/// section instead of an error or a fabricated zero.
fn read_insights_once() -> InsightsAnswer {
    let Some(data_dir) = olyvo_journal::default_data_dir() else {
        return Err(IndexFailure::NoDataDir);
    };
    olyvo_catalog::Catalog::read_insights(data_dir)
        .map_err(|error| IndexFailure::from_kind(error.kind()))
}
