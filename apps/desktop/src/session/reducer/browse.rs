//! Session reducer helpers for browse.

use super::*;

impl SessionState {
    /// Navigates the pane to the hit's parent folder and remembers the name to
    /// select **after** the live listing arrives. Nothing is selected from the
    /// index.
    pub(super) fn reveal_hit(&mut self, pane: PaneId, hit: SearchHit) -> Vec<Effect> {
        let Ok(parent) = hit_parent_path(&hit) else {
            self.search.notice = Some(SearchNotice::Failure(
                crate::models::search_model::SearchActionFailure::UnsupportedAccount,
            ));
            return Vec::new();
        };
        let name = hit.name.clone();
        let effects = self.navigate(pane, parent);
        if let Some(Effect::List { request, .. }) = effects.first() {
            self.pending_reveal = Some(PendingReveal {
                pane,
                request: *request,
                name,
            });
        }
        effects
    }

    pub(super) fn finish_reveal(&mut self, request: RequestId) {
        let Some(reveal) = self.pending_reveal.clone() else {
            return;
        };
        if reveal.request != request {
            return;
        }
        self.pending_reveal = None;
        let pane = &mut self.panes[reveal.pane.index()];
        if pane.select_name(&reveal.name) {
            pane.status = format!("已定位「{}」（已重新读取当前文件夹）", reveal.name);
        } else {
            pane.status = "索引中的这个项目已不存在；已显示重新读取的文件夹。".to_owned();
        }
    }

    pub(super) fn activate_pane(&mut self, pane: PaneId) {
        if self.pane_layout == PaneLayout::TwoPane {
            self.active_pane = pane;
        } else {
            self.active_pane = PaneId::Primary;
        }
    }

    pub(super) fn navigate(&mut self, pane: PaneId, path: CloudPath) -> Vec<Effect> {
        self.activate_pane(pane);
        let request = self.issue_request(pane);
        if self.connection == Connection::Probing {
            self.connection = Connection::Ready;
        }
        vec![self.panes[pane.index()].start_navigation(path, request)]
    }

    pub(super) fn go_back(&mut self, pane: PaneId) -> Vec<Effect> {
        let request = self.issue_request(pane);
        self.panes[pane.index()]
            .go_back(request)
            .into_iter()
            .collect()
    }

    pub(super) fn go_forward(&mut self, pane: PaneId) -> Vec<Effect> {
        let request = self.issue_request(pane);
        self.panes[pane.index()]
            .go_forward(request)
            .into_iter()
            .collect()
    }

    pub(super) fn activate_selected(&mut self, pane: PaneId) -> Vec<Effect> {
        match self.panes[pane.index()].activate_selected() {
            Some(path) => self.navigate(pane, path),
            None => Vec::new(),
        }
    }

    pub(super) fn issue_request(&mut self, pane: PaneId) -> RequestId {
        self.next_request = self.next_request.wrapping_add(1);
        RequestId {
            pane,
            sequence: self.next_request,
        }
    }

    pub(super) fn known_browsable_remotes(&self) -> Vec<String> {
        let mut remotes = self.remotes.clone();
        remotes.extend(
            self.app_owned_remotes
                .iter()
                .map(|name| format!("app/{name}")),
        );
        remotes.extend(self.accounts.accounts.iter().map(|a| a.remote.clone()));
        remotes.sort();
        remotes.dedup();
        remotes
    }

    pub(super) fn apply_probe_state(&mut self) {
        match &self.connection {
            Connection::Ready => {
                let known = self.known_browsable_remotes();
                for pane in PaneId::ALL {
                    let state = &mut self.panes[pane.index()];
                    if state.remote_missing(&known) {
                        state.reset();
                    }
                }
                let visible = self.visible_remotes();
                if visible.is_empty() {
                    self.connection = Connection::NoRemotes;
                    if self.configured_remote_count() == 0 {
                        self.reset_panes("尚未配置任何云盘");
                    }
                } else {
                    let status = format!("已连接 {} 个存储位置", visible.len());
                    self.set_idle_pane_status(&status);
                }
            }
            Connection::NoRemotes => {
                let known = self.known_browsable_remotes();
                for pane in PaneId::ALL {
                    let state = &mut self.panes[pane.index()];
                    if state.remote_missing(&known) {
                        state.reset();
                    }
                }
                if self.configured_remote_count() == 0 {
                    self.reset_panes("尚未配置任何云盘");
                }
            }
            Connection::MissingRclone => self.reset_panes("未检测到 rclone"),
            Connection::Broken(_) => self.reset_panes("rclone 命令执行失败"),
            Connection::Probing => {}
        }
    }

    pub(super) fn reset_panes(&mut self, status: &str) {
        for pane in PaneId::ALL {
            let state = &mut self.panes[pane.index()];
            state.reset();
            state.status = status.to_owned();
        }
    }

    pub(super) fn set_idle_pane_status(&mut self, status: &str) {
        for pane in PaneId::ALL {
            let state = &mut self.panes[pane.index()];
            if state.location.is_none() {
                state.status = status.to_owned();
            }
        }
    }
}
