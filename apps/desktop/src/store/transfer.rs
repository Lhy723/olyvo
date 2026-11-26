use super::SessionStore;
use crate::models::recent_model::RECENT_UI_LIMIT;
use crate::models::search_model::{SEARCH_DEBOUNCE, SearchRequestId};
use crate::session::{Command, Event, RecentRequestId};
use gpui_kit::Context;
use olyvo_catalog::CancelToken;
use std::collections::BTreeMap;

impl SessionStore {
    /// Search/recent tokens live only while their request is in flight. A
    /// finished request releases its token; clearing the index cancels all.
    pub(super) fn release_finished_search(&mut self, event: &Event) {
        match event {
            Event::SearchFinished { request, .. } => {
                remove_token(&mut self.search_tokens, request.0);
            }
            Event::IndexCleared => {
                cancel_tokens(&mut self.search_tokens);
            }
            _ => {}
        }
    }

    pub(super) fn release_finished_recent(&mut self, event: &Event) {
        match event {
            Event::RecentFinished { request, .. } => {
                remove_token(&mut self.recent_tokens, request.0);
            }
            Event::IndexCleared => {
                cancel_tokens(&mut self.recent_tokens);
            }
            _ => {}
        }
    }

    pub(super) fn run_search_effect(&mut self, request: SearchRequestId, query: String) {
        let token = CancelToken::new();
        self.search_tokens.insert(request.0, token.clone());
        self.catalog.search(request.0, query, token);
    }

    pub(super) fn cancel_search(&mut self, request: SearchRequestId) {
        if let Some(token) = self.search_tokens.remove(&request.0) {
            token.cancel();
        }
    }

    pub(super) fn run_recent_effect(&mut self, request: RecentRequestId) {
        let token = CancelToken::new();
        self.recent_tokens.insert(request.0, token.clone());
        self.catalog.recent(request.0, RECENT_UI_LIMIT, token);
    }

    /// Starts the one debounce timer for the current query generation. The
    /// reducer drops the request if the query changes before it fires.
    pub(super) fn schedule_search(&mut self, cx: &mut Context<Self>) {
        let Some(request) = self.state().pending_search() else {
            return;
        };
        if self.scheduled_search == Some(request) {
            return;
        }
        self.scheduled_search = Some(request);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            let _ = this.update(cx, |store, cx| store.fire_search(request, cx));
        })
        .detach();
    }

    fn fire_search(&mut self, request: SearchRequestId, cx: &mut Context<Self>) {
        if self.scheduled_search == Some(request) {
            self.scheduled_search = None;
        }
        let effects = self.apply_command_global(Command::BeginSearch { request });
        self.run_effects(effects, cx);
        self.changed(cx);
    }
}

/// Removes the token of a finished request.
fn remove_token(tokens: &mut BTreeMap<u64, CancelToken>, request: u64) {
    tokens.remove(&request);
}

/// Cancels and forgets every in-flight token; used when the index is cleared.
fn cancel_tokens(tokens: &mut BTreeMap<u64, CancelToken>) {
    for token in tokens.values() {
        token.cancel();
    }
    tokens.clear();
}

#[cfg(test)]
mod tests {
    // Explicit imports only: a glob import would bring GPUI's test macro into
    // scope and shadow the standard `#[test]` attribute.
    use super::{cancel_tokens, remove_token};
    use olyvo_catalog::CancelToken;
    use std::collections::BTreeMap;

    #[test]
    fn a_finished_search_releases_only_its_token() {
        let mut tokens = BTreeMap::new();
        let finished = CancelToken::new();
        let running = CancelToken::new();
        tokens.insert(1, finished.clone());
        tokens.insert(2, running.clone());

        remove_token(&mut tokens, 1);

        assert_eq!(tokens.len(), 1);
        assert!(tokens.contains_key(&2));
        assert!(!finished.is_cancelled());
        assert!(!running.is_cancelled());
    }

    #[test]
    fn clearing_the_index_cancels_every_remaining_token() {
        let mut tokens = BTreeMap::new();
        let first = CancelToken::new();
        let second = CancelToken::new();
        tokens.insert(1, first.clone());
        tokens.insert(2, second.clone());

        cancel_tokens(&mut tokens);

        assert!(tokens.is_empty());
        assert!(first.is_cancelled());
        assert!(second.is_cancelled());
    }
}
