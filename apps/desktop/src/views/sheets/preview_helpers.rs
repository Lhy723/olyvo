//! Pure Preview 2.0 helpers: zoom/rotation bounds, sibling stepping, safe JSON
//! formatting and a deliberately small Markdown renderer. No remote resource
//! loader exists in this module.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StructuredKind {
    Markdown,
    Json,
}

pub(crate) fn structured_kind(name: &str) -> Option<StructuredKind> {
    let ext = std::path::Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())?
        .to_ascii_lowercase();
    match ext.as_str() {
        "md" | "markdown" => Some(StructuredKind::Markdown),
        "json" => Some(StructuredKind::Json),
        _ => None,
    }
}

pub(crate) fn clamp_zoom(zoom: f32) -> f32 {
    if zoom.is_nan() {
        1.0
    } else {
        zoom.clamp(0.25, 8.0)
    }
}

pub(crate) fn zoom_step(zoom: f32, delta: f32) -> f32 {
    clamp_zoom(zoom + delta)
}

pub(crate) fn step_index(len: usize, current: Option<usize>, delta: i32) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let current = current? as i64;
    let next = current.saturating_add(delta as i64);
    (0..len as i64).contains(&next).then_some(next as usize)
}

pub(crate) fn next_rotation(current: u32, delta: i32) -> u32 {
    (current as i64 + delta as i64).rem_euclid(360) as u32
}

pub(crate) fn pretty_json(source: &str) -> Result<String, String> {
    let value: serde_json::Value =
        serde_json::from_str(source).map_err(|_| "JSON 格式无效，已保留原始源码。".to_owned())?;
    serde_json::to_string_pretty(&value).map_err(|_| "JSON 美化失败，已保留原始源码。".to_owned())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MarkdownSpan {
    Text(String),
    Code(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MarkdownBlock {
    Heading(u8, Vec<MarkdownSpan>),
    Paragraph(Vec<MarkdownSpan>),
    List(Vec<Vec<MarkdownSpan>>),
    Code(String),
}

/// Parses headings, lists, fenced code, inline code and link text. Image/link
/// URLs are discarded; only their visible text survives, so structured preview
/// cannot trigger a remote fetch.
pub(crate) fn parse_markdown(source: &str) -> Vec<MarkdownBlock> {
    let mut blocks = Vec::new();
    let mut lines = source.lines();
    while let Some(line) = lines.next() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("```") {
            let mut code = String::new();
            for line in lines.by_ref() {
                if line.trim_start().starts_with("```") {
                    break;
                }
                code.push_str(line);
                code.push('\n');
            }
            blocks.push(MarkdownBlock::Code(code));
            continue;
        }
        let level = trimmed.bytes().take_while(|byte| *byte == b'#').count();
        if (1..=6).contains(&level) {
            blocks.push(MarkdownBlock::Heading(
                level as u8,
                parse_inline(trimmed[level..].trim()),
            ));
            continue;
        }
        if trimmed == "-"
            || trimmed == "*"
            || trimmed.starts_with("- ")
            || trimmed.starts_with("* ")
        {
            let mut items = vec![parse_inline(trimmed[1..].trim())];
            for line in lines.by_ref() {
                let candidate = line.trim();
                if !(candidate.starts_with("- ") || candidate.starts_with("* ")) {
                    break;
                }
                items.push(parse_inline(candidate[1..].trim()));
            }
            blocks.push(MarkdownBlock::List(items));
            continue;
        }
        blocks.push(MarkdownBlock::Paragraph(parse_inline(trimmed)));
    }
    blocks
}

fn parse_inline(source: &str) -> Vec<MarkdownSpan> {
    let mut spans = Vec::new();
    let mut plain = String::new();
    let chars: Vec<char> = source.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '`' {
            if !plain.is_empty() {
                spans.push(MarkdownSpan::Text(std::mem::take(&mut plain)));
            }
            index += 1;
            let mut code = String::new();
            while index < chars.len() && chars[index] != '`' {
                code.push(chars[index]);
                index += 1;
            }
            if index < chars.len() {
                index += 1;
            }
            spans.push(MarkdownSpan::Code(code));
            continue;
        }
        if chars[index] == '['
            && let Some(close) = (index + 1..chars.len()).find(|at| chars[*at] == ']')
        {
            let label: String = chars[index + 1..close].iter().collect();
            if !plain.is_empty() {
                spans.push(MarkdownSpan::Text(std::mem::take(&mut plain)));
            }
            spans.push(MarkdownSpan::Text(label));
            index = close + 1;
            if index < chars.len() && chars[index] == '(' {
                while index < chars.len() && chars[index] != ')' {
                    index += 1;
                }
                if index < chars.len() {
                    index += 1;
                }
            }
            continue;
        }
        plain.push(chars[index]);
        index += 1;
    }
    if !plain.is_empty() || spans.is_empty() {
        spans.push(MarkdownSpan::Text(plain));
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_and_sibling_boundaries_are_clamped() {
        assert_eq!(clamp_zoom(f32::NAN), 1.0);
        assert_eq!(clamp_zoom(0.01), 0.25);
        assert_eq!(zoom_step(7.9, 1.0), 8.0);
        assert_eq!(step_index(3, Some(0), -1), None);
        assert_eq!(step_index(3, Some(1), 1), Some(2));
        assert_eq!(step_index(0, Some(0), 1), None);
        assert_eq!(next_rotation(270, 90), 0);
    }

    #[test]
    fn json_pretty_print_is_lossless_and_invalid_input_is_honest() {
        let pretty = pretty_json(r#"{"b":2,"a":[1,true]}"#).expect("valid json");
        assert!(pretty.contains('\n'));
        let value: serde_json::Value = serde_json::from_str(&pretty).expect("pretty json");
        assert_eq!(value["b"], 2);
        assert!(pretty_json("{bad").is_err());
    }

    #[test]
    fn markdown_never_emits_link_or_image_urls() {
        let blocks = parse_markdown(
            "# Title\n\n- one\n- `two`\n\n[site](https://example.invalid/x)\n\n![alt](https://example.invalid/i.png)\n\n```txt\n<x>\n```",
        );
        let rendered = format!("{blocks:?}");
        assert!(rendered.contains("Title"));
        assert!(rendered.contains("site"));
        assert!(rendered.contains("alt"));
        assert!(!rendered.contains("https://"));
        assert!(!rendered.contains("example.invalid"));
    }
}
