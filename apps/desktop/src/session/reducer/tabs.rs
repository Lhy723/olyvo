//! Session reducer helpers for tabs.

use super::*;

impl SessionState {
    /// Captures the route and Browse directory used by tab duplication and
    /// closed-tab restoration. This is the same minimal shape as persisted tabs.
    pub(crate) fn tab_snapshot(&self) -> TabSnapshot {
        match self.route {
            Route::Browse => self
                .pane(PaneId::Primary)
                .location()
                .map(TabSnapshot::from_browse)
                .unwrap_or_else(|| TabSnapshot::from_route(Route::Browse)),
            route => TabSnapshot::from_route(route),
        }
    }

    /// Closed tabs are session-global even though each open tab owns a
    /// `SessionState`; `SessionStore` mirrors this stack across open tabs.
    pub(crate) fn closed_tabs(&self) -> &VecDeque<TabSnapshot> {
        &self.closed_tabs
    }

    pub(crate) fn push_closed_tabs(&mut self, snapshots: &[TabSnapshot]) {
        for snapshot in snapshots {
            self.closed_tabs.push_front(snapshot.clone());
        }
        self.closed_tabs.truncate(MAX_CLOSED_TABS);
    }

    pub(crate) fn pop_closed_tab(&mut self) -> Option<TabSnapshot> {
        self.closed_tabs.pop_front()
    }

    /// Synchronizes app-global connection, remote, quota, index, and sidebar
    /// state from another tab's [`SessionState`]. Used when creating a new tab
    /// or broadcasting global updates across open tabs.
    pub fn sync_shared_from(&mut self, other: &Self) {
        self.sidebar_collapsed = other.sidebar_collapsed;
        self.connection = other.connection.clone();
        self.remotes = other.remotes.clone();
        self.rclone_version = other.rclone_version.clone();
        self.transfer_snapshot = other.transfer_snapshot.clone();
        self.interrupted_dismissed = other.interrupted_dismissed;
        self.index = other.index.clone();
        self.index_failure = other.index_failure;
        self.scanning = other.scanning.clone();
        self.last_scan = other.last_scan.clone();
        self.recent = other.recent.clone();
        self.accounts = other.accounts.clone();
        self.setup = other.setup.clone();
        self.config = other.config.clone();
        self.app_owned_remotes = other.app_owned_remotes.clone();
        self.verified_app_owned = other.verified_app_owned.clone();
        self.failed_app_owned = other.failed_app_owned.clone();
        self.app_owned_meta = other.app_owned_meta.clone();
        self.verified_imported = other.verified_imported.clone();
        self.failed_imported = other.failed_imported.clone();
        self.quotas = other.quotas.clone();
        self.quota_generation = other.quota_generation;
        self.browse_view_mode = other.browse_view_mode;
        self.closed_tabs = other.closed_tabs.clone();
    }
}
