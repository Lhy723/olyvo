//! `⌘⇧G` / `Ctrl+Shift+G` "go to path" sheet (V7-4B).
//!
//! The input is prefilled with the active pane's `CloudPath` and accepts a
//! fully qualified `remote:path` or a path relative to the *current remote's
//! root* (`docs/2024` in remote `drive` means `drive:docs/2024`).
//!
//! [`resolve_go_to_path`] re-parses every keystroke under the grammar
//! `CloudPath::parse` enforces and never dispatches an illegal path, because
//! navigating is what spawns `rclone lsjson`. Completions come from configured
//! remotes and the in-memory `DirListingCache` only, so the sheet issues no
//! network request. Completion is keyboard-first: `↑`/`↓` move the highlight,
//! `Tab` writes the highlighted row into the input and completes one level
//! deeper, and `↵` validates before it navigates. `Esc` closes it through
//! `Command::CloseSheet`, and `focus_after_sheet_close` returns keyboard focus
//! to the active pane.
//!
//! The sheet's entrance rides the shell's shared `motion::overlay_transition`
//! (`OlyvoApp::render_sheet_overlay`), so it opens on the same curve and duration
//! as the other modal overlays and snaps open in one frame under Reduce Motion.
//! The 135 ms row-highlight transition below is a separate in-sheet
//! micro-interaction; the view adds no entrance of its own, which would double
//! the modal fade.

use crate::motion::micro_transition;
use crate::session::{Command, ProbeStatus, SidebarRemote, WorkspaceView};
use crate::store::SessionStore;
use crate::theme::palette::Palette;
use gpui_kit::assets::IconName;
use gpui_kit::base::transition;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{
    Disableable as _, Icon, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::*;
use olyvo_domain::{CloudEntry, CloudPath, DomainError};

/// Why the typed text cannot become a navigable `CloudPath`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GoToPathError {
    Empty,
    /// A remote-relative path with no active pane location to resolve against.
    NoActiveRemote,
    InvalidRemote,
    /// The path grammar rejected the rest: absolute, `.`/`..`, control chars.
    InvalidPath,
    /// Syntactically valid, but no configured remote answers to that name.
    UnknownRemote,
}

impl GoToPathError {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Empty => "请输入云盘路径",
            Self::NoActiveRemote => "当前没有可用的远端，请先在侧栏打开一个云盘",
            Self::InvalidRemote => "远端名不合法（不能含 : / \\，也不能以 - 开头）",
            Self::InvalidPath => "路径不合法（不能以 / 开头，也不能含 . 或 .. 段）",
            Self::UnknownRemote => "该远端未配置，请先在侧栏连接它",
        }
    }
}

fn from_domain_error(error: DomainError) -> GoToPathError {
    match error {
        DomainError::InvalidRemote => GoToPathError::InvalidRemote,
        _ => GoToPathError::InvalidPath,
    }
}

/// Resolves the sheet's text into the path the active pane should open.
///
/// `known_remotes` are the configured remote names: an unknown one is refused
/// here instead of being discovered by a failing listing, so a typo never
/// reaches the network. An empty list means "no evidence" and rejects nothing.
pub(crate) fn resolve_go_to_path(
    input: &str,
    active: Option<&CloudPath>,
    known_remotes: &[String],
) -> Result<CloudPath, GoToPathError> {
    let text = input.trim();
    if text.is_empty() {
        return Err(GoToPathError::Empty);
    }
    let path = if text.contains(':') {
        // `remote:path` is taken verbatim: the grammar guard stays in one place.
        CloudPath::parse(text).map_err(from_domain_error)?
    } else {
        let active = active.ok_or(GoToPathError::NoActiveRemote)?;
        let root = CloudPath::root(active.remote()).map_err(from_domain_error)?;
        // A leading `/` here only means "from this remote's root".
        match text.trim_matches('/') {
            "" => root,
            relative => root.join_relative(relative).map_err(from_domain_error)?,
        }
    };
    let known = |name: &String| name == path.remote() || name == path.remote_name();
    if !known_remotes.is_empty() && !known_remotes.iter().any(known) {
        return Err(GoToPathError::UnknownRemote);
    }
    Ok(path)
}

/// Rows rendered under the input; the sheet is a jump dialog, not a picker.
pub(crate) const MAX_CANDIDATES: usize = 8;

/// One completion row: `value` is shown and replaces the input, in the form
/// being typed (absolute stays absolute, relative stays relative).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PathCandidate {
    pub value: String,
    pub is_remote: bool,
}

/// Splits a typed path into the directory to complete from and the partial last
/// segment: `"a/bc"` -> `("a", "bc")`, `"a/"` -> `("a", "")`.
fn split_directory(path: &str) -> (&str, &str) {
    match path.strip_suffix('/') {
        Some(dir) => (dir, ""),
        None => path.rsplit_once('/').unwrap_or(("", path)),
    }
}

/// Completions for what is typed: the sub-directories of one `DirListingCache`
/// entry, plus the connected remote names while a remote is still being named.
/// `cached` is a non-mutating cache read; nothing here can start a listing.
pub(crate) fn go_to_path_candidates(
    input: &str,
    active: Option<&CloudPath>,
    remotes: &[String],
    cached: impl Fn(&CloudPath) -> Option<Vec<CloudEntry>>,
) -> Vec<PathCandidate> {
    let text = input.trim();
    let (typed, dir_text) = match text.split_once(':') {
        Some((remote, path)) => (Some(remote), path),
        None => (None, text.trim_start_matches('/')),
    };
    let absolute = typed.is_some();
    let (dir, partial) = split_directory(dir_text);
    let partial_lower = partial.to_lowercase();
    let matches = |name: &str| name.to_lowercase().starts_with(&partial_lower);
    let mut out: Vec<PathCandidate> = Vec::new();

    // Directories come from a listing the user already visited; the input form
    // decides whether the replacement stays absolute or relative.
    if let Some(remote) = typed.or(active.map(CloudPath::remote))
        && let Ok(dir_path) = CloudPath::parse(&format!("{remote}:{dir}"))
        && let Some(entries) = cached(&dir_path)
    {
        for entry in entries.iter().filter(|e| e.is_dir && matches(&e.name)) {
            // `CloudPath::join` re-checks the segment with the same grammar as
            // the rest of the app, so a listing entry named `..`, containing a
            // slash or a control character cannot become a candidate path.
            let Ok(child) = dir_path.join(&entry.name) else {
                continue;
            };
            let value = if absolute {
                child.to_string()
            } else {
                child.relative_path().to_owned()
            };
            out.push(PathCandidate {
                value,
                is_remote: false,
            });
            if out.len() == MAX_CANDIDATES {
                break;
            }
        }
    }

    // Remote names only complete while the first segment is being typed in the
    // relative form; an absolute input already names its remote.
    if !absolute && dir.is_empty() {
        let roots = remotes.iter().filter(|r| matches(r));
        out.extend(
            roots
                // Never offer a remote name the grammar would refuse.
                .filter_map(|remote| CloudPath::root(remote).ok())
                .take(MAX_CANDIDATES)
                .map(|root| PathCandidate {
                    value: root.to_string(),
                    is_remote: true,
                }),
        );
    }
    out.truncate(MAX_CANDIDATES);
    out
}

/// The row `↑`/`↓` moves to: `None` enters the list at the top (forward) or the
/// bottom (backward), and both ends wrap, so a short list stays fully reachable
/// with one repeated key. An empty list has nothing to highlight.
pub(crate) fn candidate_step(selected: Option<usize>, len: usize, forward: bool) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match (selected, forward) {
        (None, true) => 0,
        (None, false) => len - 1,
        (Some(index), true) => (index + 1) % len,
        (Some(index), false) => (index + len - 1) % len,
    })
}

/// What `Tab` writes for a candidate: a directory gains the `/` that makes its
/// own children the next completion set, while a remote root already ends in
/// `:` and is used as-is.
pub(crate) fn completion_value(candidate: &PathCandidate) -> String {
    let mut value = candidate.value.clone();
    if !candidate.is_remote && !value.ends_with('/') {
        value.push('/');
    }
    value
}

/// Remotes worth completing: ones with a live `Connected` status. With no probe
/// evidence at all the configured list is kept, so a fresh session still
/// completes what the sidebar shows.
pub(crate) fn connected_remote_names(remotes: &[SidebarRemote]) -> Vec<String> {
    let connected: Vec<String> = remotes
        .iter()
        .filter(|remote| remote.probe_status == ProbeStatus::Connected)
        .map(|remote| remote.raw_name.clone())
        .collect();
    if !connected.is_empty() {
        return connected;
    }
    remotes.iter().map(|r| r.raw_name.clone()).collect()
}

/// Shown under the title; `Esc` really does return to the active pane.
const HINT: &str = "输入 remote:path，或相对当前远端根目录的路径 · Esc 取消并返回当前 Pane";

/// Modal path jump sheet mounted above the workspace card.
pub(crate) struct GoToPathSheet {
    store: Entity<SessionStore>,
    input: Entity<InputState>,
    /// The pane location the relative form resolves against.
    active: Option<CloudPath>,
    /// Configured remote names (the unknown-remote guard) and the connected
    /// subset used for completions, snapshotted when the sheet opens.
    configured: Vec<String>,
    remotes: Vec<String>,
    resolved: Option<CloudPath>,
    error: Option<GoToPathError>,
    /// Row the `↑`/`↓` keys highlighted in the current completion list. Reset
    /// on every text change so a stale index can never point at another path.
    selected: Option<usize>,
    _sub: Subscription,
}

impl GoToPathSheet {
    pub(crate) fn new(
        store: Entity<SessionStore>,
        prefill: CloudPath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(prefill.to_string())
                .placeholder(HINT)
        });
        let (configured, remotes) = {
            let state = store.read(cx).state();
            let names = state.configured_remote_names();
            (names, connected_remote_names(&state.sidebar_remotes()))
        };
        let _sub = cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Change => {
                this.revalidate(cx);
                cx.notify();
            }
            InputEvent::PressEnter { .. } => this.submit(cx),
            _ => {}
        });
        let mut sheet = Self {
            store,
            input,
            active: Some(prefill),
            configured,
            remotes,
            resolved: None,
            error: None,
            selected: None,
            _sub,
        };
        // The prefill is a real pane location, so the first frame already knows
        // whether it resolves — the user does not have to type to find out.
        sheet.revalidate(cx);
        sheet
    }

    fn revalidate(&mut self, cx: &App) {
        let text = self.input.read(cx).value().to_string();
        // New text is a new completion list: keeping the old index would move
        // the highlight to whichever unrelated row now sits there.
        self.selected = None;
        match resolve_go_to_path(&text, self.active.as_ref(), &self.configured) {
            Ok(path) => {
                self.error = None;
                self.resolved = Some(path);
            }
            Err(error) => {
                self.error = Some(error);
                self.resolved = None;
            }
        }
    }

    /// The completions for the text currently in the input. Rendering, the
    /// `↑`/`↓` keys and `Tab` all read this one list, so an index always means
    /// the row the user sees.
    fn candidates(&self, cx: &App) -> Vec<PathCandidate> {
        let text = self.input.read(cx).value().to_string();
        go_to_path_candidates(&text, self.active.as_ref(), &self.remotes, |path| {
            self.store.read(cx).cached_directory(path)
        })
    }

    /// Moves the highlight one row. The step itself is
    /// [`candidate_step`] so the wrap-around is tested without a window.
    fn step_selection(&mut self, forward: bool, cx: &App) {
        self.selected = candidate_step(self.selected, self.candidates(cx).len(), forward);
    }

    /// `Tab`: writes the highlighted row (the first one when nothing is
    /// highlighted yet) into the input and leaves the completion for the level
    /// below it ready. Returns whether anything was filled, so the key is only
    /// swallowed when the sheet really handled it.
    fn accept_highlighted(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let candidates = self.candidates(cx);
        let index = self.selected.unwrap_or(0);
        let Some(candidate) = candidates.get(index) else {
            return false;
        };
        let value = completion_value(candidate);
        self.input
            .update(cx, |input, cx| input.set_value(value, window, cx));
        // `set_value` emits no `Change`, so validate the new value here.
        self.revalidate(cx);
        self.focus_input(window, cx);
        cx.notify();
        true
    }

    /// `↵`: the highlighted completion is validated like typed text, so a row
    /// chosen with `↓` jumps without a second keystroke. Never dispatches an
    /// unresolvable path.
    fn submit(&mut self, cx: &mut Context<Self>) {
        let highlighted = self.selected.and_then(|index| {
            self.candidates(cx).get(index).and_then(|row| {
                resolve_go_to_path(&row.value, self.active.as_ref(), &self.configured).ok()
            })
        });
        // Unresolved text stops here: nothing is dispatched, so no listing is
        // requested for a path the grammar rejects.
        let Some(path) = highlighted.or_else(|| self.resolved.clone()) else {
            return;
        };
        self.store.update(cx, |store, cx| {
            let pane = store.state().active_pane();
            store.dispatch(Command::SetWorkspaceView(WorkspaceView::Browse), cx);
            store.dispatch(Command::Navigate { pane, path }, cx);
            store.dispatch(Command::CloseSheet, cx);
        });
    }

    /// Hands the keyboard to the path input; the sheet is keyboard-first.
    pub(crate) fn focus_input(&self, window: &mut Window, cx: &mut App) {
        self.input.read(cx).focus_handle(cx).focus(window, cx);
    }
}

/// Background wash of one candidate row. Both ends share the highlight's hue
/// and only its alpha moves, so the 135ms transition fades the wash in and out
/// instead of travelling through black on the way to it.
fn highlight_wash(highlighted: bool, p: &Palette) -> Hsla {
    if highlighted {
        p.selected_bg
    } else {
        Hsla {
            a: 0.0,
            ..p.selected_bg
        }
    }
}

/// One clickable completion row; choosing it rewrites the input. The row the
/// arrow keys highlighted reads as selected, so mouse and keyboard agree.
fn candidate_row(
    index: usize,
    row: &PathCandidate,
    highlighted: bool,
    window: &mut Window,
    cx: &mut Context<GoToPathSheet>,
) -> AnyElement {
    let p = Palette::current(cx);
    let value = row.value.clone();
    let (icon, tint) = match row.is_remote {
        true => (IconName::Cloud, p.accent_text),
        false => (IconName::Folder, p.text_muted),
    };
    // `↑`/`↓` and the pointer move the highlight between rows; `micro_transition`
    // slides the wash across in 135ms, or in one frame under Reduce Motion.
    let wash = transition(
        (("go-to-path-candidate", index), "background"),
        highlight_wash(highlighted, &p),
        micro_transition(cx.reduce_motion()),
        window,
        cx,
    );
    h_flex()
        .id(("go-to-path-candidate", index))
        .w_full()
        .gap_2()
        .px_2()
        .py_1p5()
        .rounded(px(6.))
        .cursor_pointer()
        .bg(wash)
        .hover(|style| style.bg(p.hover_bg))
        .child(Icon::new(icon).xsmall().text_color(tint))
        .child(div().text_xs().text_color(p.text).child(value.clone()))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.input
                .update(cx, |input, cx| input.set_value(value.clone(), window, cx));
            // `set_value` emits no `Change`, so validate the new value here.
            this.revalidate(cx);
            this.focus_input(window, cx);
            cx.notify();
        }))
        .into_any_element()
}

impl Render for GoToPathSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::current(cx);
        let lookups = self.candidates(cx);
        let selected = self.selected;
        let rows: Vec<AnyElement> = lookups
            .iter()
            .enumerate()
            .map(|(index, row)| candidate_row(index, row, selected == Some(index), window, cx))
            .collect();
        // Validation line: what `↵` opens, or why it would not.
        let (icon, tint, status) = match (&self.resolved, self.error) {
            (Some(path), _) => (IconName::CircleCheck, p.success, path.to_string()),
            (None, Some(error)) => (IconName::Info, p.danger, error.message().to_owned()),
            (None, None) => (IconName::Info, p.text_muted, String::new()),
        };

        v_flex()
            .id("go-to-path-modal")
            .w(px(520.))
            .p_5()
            .gap_2()
            .rounded(px(12.))
            .bg(p.card_bg)
            .border_1()
            .border_color(p.border_strong)
            .child(div().text_size(px(15.)).font_semibold().child("跳转到路径"))
            .child(div().text_xs().text_color(p.text_muted).child(HINT))
            .child(
                // The input owns the keystrokes; the sheet listens on the
                // wrapper so `↑`/`↓`/`Tab` complete instead of moving the
                // caret or stepping focus.
                div()
                    .w_full()
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        // Modified arrows keep their system/editing meaning.
                        if event.keystroke.modifiers.modified() {
                            return;
                        }
                        if event.keystroke.key == "tab" {
                            if this.accept_highlighted(window, cx) {
                                cx.stop_propagation();
                            }
                            return;
                        }
                        match event.keystroke.key.as_str() {
                            "down" => {
                                this.step_selection(true, cx);
                                cx.notify();
                                cx.stop_propagation();
                            }
                            "up" => {
                                this.step_selection(false, cx);
                                cx.notify();
                                cx.stop_propagation();
                            }
                            _ => {}
                        }
                    }))
                    .child(Input::new(&self.input).small().cleanable(true)),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_1p5()
                    .child(Icon::new(icon).xsmall().text_color(tint))
                    .child(div().truncate().text_xs().text_color(tint).child(status)),
            )
            .children(rows)
            .child(
                Button::new("go-to-path-submit")
                    .primary()
                    .small()
                    .disabled(self.resolved.is_none())
                    .label("跳转 (↵)")
                    .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
            )
    }
}

#[cfg(test)]
#[path = "go_to_path_sheet_tests.rs"]
mod tests;
