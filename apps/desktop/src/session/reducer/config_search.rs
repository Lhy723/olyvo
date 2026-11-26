//! Session reducer helpers for config search.

use super::*;

impl SessionState {
    pub(super) fn apply_accounts_command(&mut self, command: AccountsCommand) -> Vec<Effect> {
        self.accounts
            .apply(command)
            .into_iter()
            .map(Effect::from)
            .collect()
    }

    pub(super) fn set_search_query(&mut self, query: String) -> Vec<Effect> {
        if self.search.query == query {
            return Vec::new();
        }
        let cancel = (self.search.status == SearchStatus::Loading)
            .then_some(self.search.request)
            .flatten();
        let empty = query.trim().is_empty();
        let request = if empty {
            None
        } else {
            self.next_search = self.next_search.wrapping_add(1);
            Some(SearchRequestId(self.next_search))
        };
        self.search = SearchState {
            query,
            status: if empty {
                SearchStatus::Idle
            } else {
                SearchStatus::Debouncing
            },
            request,
            results: None,
            error: None,
            notice: None,
        };
        cancel
            .map(|request| Effect::CancelSearch { request })
            .into_iter()
            .collect()
    }

    /// Starts a new search generation. The store schedules the 150 ms debounce
    /// for the returned id.
    pub(super) fn arm_search(&mut self) -> Option<SearchRequestId> {
        if self.search.query.trim().is_empty() {
            return None;
        }
        self.next_search = self.next_search.wrapping_add(1);
        Some(SearchRequestId(self.next_search))
    }

    pub(super) fn retry_search(&mut self) -> Vec<Effect> {
        if self.search.query.trim().is_empty()
            || matches!(
                self.search.status,
                SearchStatus::Loading | SearchStatus::Debouncing
            )
            || !self.can_search()
        {
            return Vec::new();
        }
        let request = self.arm_search();
        self.search.request = request;
        self.search.status = if request.is_some() {
            SearchStatus::Debouncing
        } else {
            SearchStatus::Idle
        };
        self.search.error = None;
        self.search.notice = None;
        Vec::new()
    }

    pub(super) fn begin_search(&mut self, request: SearchRequestId) -> Vec<Effect> {
        if self.search.status != SearchStatus::Debouncing || self.search.request != Some(request) {
            return Vec::new();
        }
        if !self.can_search() {
            // Index off: the view shows the privacy CTA instead of a query.
            self.search.status = SearchStatus::Idle;
            self.search.request = None;
            return Vec::new();
        }
        self.search.status = SearchStatus::Loading;
        self.search.error = None;
        vec![Effect::Search {
            request,
            query: self.search.query.clone(),
        }]
    }

    pub(super) fn apply_setup_command(&mut self, command: SetupCommand) -> Vec<Effect> {
        let is_open = matches!(command, SetupCommand::Open);
        let effects = self.setup.apply(command);
        // Keep the wizard's environment view in sync with the canonical probe
        // result; selection and live-probe state remain owned by SetupState.
        if is_open {
            let connection = self.connection.clone();
            let rclone = RcloneState::from_probe(
                self.rclone_version.clone(),
                self.remotes.clone(),
                connection == Connection::MissingRclone,
                matches!(connection, Connection::Broken(_)),
            );
            let synced = self.setup.apply_probe(rclone);
            debug_assert!(synced.is_empty());
        }
        effects.into_iter().map(Effect::from).collect()
    }

    pub(super) fn apply_index_snapshot(&mut self, snapshot: IndexSnapshot) -> Vec<Effect> {
        let was_ready = self.can_search();
        let was_enabled = self.index.enabled;
        self.index = snapshot;
        // A snapshot says nothing about whether the previous user action
        // succeeded: several commands emit `Failed` and then a snapshot. The
        // failure is cleared by an explicit dismissal or by starting a new
        // index action, never by a snapshot in the same batch.
        let mut effects = Vec::new();
        if !was_ready
            && self.can_search()
            && !self.search.query.trim().is_empty()
            && matches!(self.search.status, SearchStatus::Idle)
        {
            let request = self.arm_search();
            self.search.request = request;
            self.search.status = SearchStatus::Debouncing;
        }
        // A newly enabled index can answer Recent; a disabled one must drop
        // its snapshot so no stale index rows are shown as current.
        if !was_enabled && self.index.enabled {
            effects.extend(self.load_recent());
        } else if was_enabled && !self.index.enabled {
            self.recent = RecentState::default();
        }
        effects
    }

    pub(super) fn load_recent(&mut self) -> Vec<Effect> {
        if !self.can_search() {
            return Vec::new();
        }
        self.next_recent = self.next_recent.wrapping_add(1);
        let request = RecentRequestId(self.next_recent);
        self.recent = RecentState {
            status: RecentStatus::Loading,
            request: Some(request),
            results: None,
            error: None,
        };
        vec![Effect::Recent { request }]
    }

    /// Seeds a local managed remote as an unverified account shell. This is
    /// display data only; the returned effect requests a live probe, and no
    /// local entry can set `ProbeStatus::Success`.
    pub fn seed_account_shell(&mut self, remote: &str) -> Vec<Effect> {
        self.accounts
            .seed_account_shell(remote)
            .into_iter()
            .map(Effect::from)
            .collect()
    }
}
