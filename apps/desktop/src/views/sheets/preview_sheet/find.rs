//! Pure text-find engine for Preview. Matching is case-insensitive for ASCII
//! and exact for CJK, and ranges are UTF-8 byte offsets into the original text.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FindMatch {
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Default)]
pub(crate) struct TextFindState {
    matches: Vec<FindMatch>,
    active: Option<usize>,
}

impl TextFindState {
    pub(super) fn clear(&mut self) {
        self.matches.clear();
        self.active = None;
    }

    pub(super) fn update(&mut self, text: &str, query: &str) {
        self.matches = find_matches(text, query);
        self.active = None;
    }

    pub(super) fn step(&mut self, forward: bool) -> Option<FindMatch> {
        let index = cycle_match(self.matches.len(), self.active, forward)?;
        self.active = Some(index);
        self.matches.get(index).copied()
    }

    pub(super) fn active(&self) -> Option<FindMatch> {
        self.active
            .and_then(|index| self.matches.get(index).copied())
    }

    pub(super) fn label(&self) -> String {
        match (self.active, self.matches.len()) {
            (Some(active), total) => format!("第 {}/{} 处", active + 1, total),
            (None, 0) => "无匹配".to_owned(),
            (None, total) => format!("共 {total} 处"),
        }
    }

    pub(super) fn ranges(&self) -> &[FindMatch] {
        &self.matches
    }
}

pub(super) fn find_matches(text: &str, query: &str) -> Vec<FindMatch> {
    if query.is_empty() {
        return Vec::new();
    }
    let needle: Vec<char> = query.chars().collect();
    if needle.is_empty() || needle.len() > text.chars().count() {
        return Vec::new();
    }
    let chars: Vec<char> = text.chars().collect();
    let offsets: Vec<usize> = text.char_indices().map(|(offset, _)| offset).collect();
    let mut matches = Vec::new();
    for index in 0..=chars.len() - needle.len() {
        let found = needle
            .iter()
            .zip(&chars[index..index + needle.len()])
            .all(|(wanted, actual)| wanted.eq_ignore_ascii_case(actual));
        if found {
            let start = offsets[index];
            let end =
                offsets[index + needle.len() - 1] + chars[index + needle.len() - 1].len_utf8();
            matches.push(FindMatch { start, end });
        }
    }
    matches
}

pub(super) fn cycle_match(total: usize, current: Option<usize>, forward: bool) -> Option<usize> {
    if total == 0 {
        return None;
    }
    Some(match current {
        None if forward => 0,
        None => total - 1,
        Some(index) if forward => (index + 1) % total,
        Some(index) => (index + total - 1) % total,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PreviewEscapeAction {
    CloseFind,
    CloseSheet,
}

pub(super) fn preview_escape_action(find_open: bool) -> PreviewEscapeAction {
    if find_open {
        PreviewEscapeAction::CloseFind
    } else {
        PreviewEscapeAction::CloseSheet
    }
}
