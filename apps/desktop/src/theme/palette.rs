//! WCAG-checked semantic color palette, GPUI Kit theme tuning, and shared
//! layout/typography helpers for the Arc Floating Canvas desktop shell.

use crate::theme::typography::UiTextContrast;
use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, Theme, v_flex};
use gpui_kit::*;
use std::cell::Cell;
use std::sync::Arc;

/// Unified single-bar workspace header height (spec §5.3).
pub(crate) const TOOLBAR_HEIGHT: Pixels = px(44.);
/// Collapsible semi-transparent vibrant sidebar width (spec §5.3).
pub(crate) const SIDEBAR_WIDTH: Pixels = px(220.);
pub(crate) const SIDEBAR_MIN_WIDTH: f32 = 180.;
pub(crate) const SIDEBAR_MAX_WIDTH: f32 = 360.;
/// Slide-in right inspector drawer width (spec §5.3).
pub(crate) const INSPECTOR_WIDTH: Pixels = px(280.);
/// Centered Cmd-K global cross-cloud search overlay width (spec §5.3).
pub(crate) const SEARCH_MODAL_WIDTH: Pixels = px(640.);
/// Minimum width of each pane in ArcMD dual-card split mode (spec §5.3).
pub(crate) const MIN_PANE_WIDTH: Pixels = px(320.);
/// Expanded floating transfer capsule max height (spec §5.3).
pub(crate) const DOCK_MAX_HEIGHT: Pixels = px(320.);

/// OpenType tabular figures (`tnum = 1`) so file sizes, timestamps, and
/// counters never jitter horizontally as digits change.
pub(crate) fn tabular_figures() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".into(), 1)]))
}

/// Complete semantic color tokens for Dark Vibrant and Light Vibrant modes
/// (spec §5.2). Every foreground/background pair meets WCAG 2.1 AA on
/// `card_bg`: body text (`text`, `text_muted`, `accent_text`) clears the
/// `>= 4.5:1` normal-text bar, and the semantic `success`/`amber`/`danger` and
/// file-type colors clear the `>= 3.0:1` large-text/icon bar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Palette {
    pub sidebar_bg: Hsla,
    pub sidebar_selected: Hsla,
    pub card_bg: Hsla,
    pub elevated_bg: Hsla,
    pub hover_bg: Hsla,
    pub selected_bg: Hsla,
    pub border: Hsla,
    pub border_strong: Hsla,
    pub inset_highlight: Hsla,
    /// Neutral fill for loading placeholders. Sits between `card_bg` and
    /// `border_strong` so a skeleton block reads as "content not here yet"
    /// without competing with real text or icons.
    pub skeleton_bg: Hsla,
    pub text: Hsla,
    pub text_muted: Hsla,
    pub text_subtle: Hsla,
    pub accent: Hsla,
    pub accent_fg: Hsla,
    pub accent_soft: Hsla,
    pub accent_text: Hsla,
    pub success: Hsla,
    pub success_soft: Hsla,
    pub amber: Hsla,
    pub amber_soft: Hsla,
    pub danger: Hsla,
    pub danger_soft: Hsla,
    pub file_image: Hsla,
    pub file_video: Hsla,
    pub file_audio: Hsla,
    pub file_document: Hsla,
    pub file_code: Hsla,
    pub file_archive: Hsla,
    pub scrim: Hsla,
    pub is_dark: bool,
}

type PaletteCacheKey = (bool, Hsla, UiTextContrast);

thread_local! {
    static PALETTE_CACHE: Cell<Option<(PaletteCacheKey, Palette)>> = const { Cell::new(None) };
}

impl Palette {
    /// Builds the semantic palette for Dark Vibrant (`is_dark = true`) or
    /// Light Vibrant (`is_dark = false`) mode.
    pub(crate) fn for_mode(is_dark: bool) -> Self {
        if is_dark {
            let accent: Hsla = rgb(0x22d3ee).into();
            let success: Hsla = rgb(0x34d399).into();
            let amber: Hsla = rgb(0xfbbf24).into();
            let danger: Hsla = rgb(0xfb7185).into();
            Self {
                sidebar_bg: Hsla::from(rgb(0x18191e)).opacity(0.56),
                sidebar_selected: Hsla::from(rgb(0xffffff)).opacity(0.10),
                card_bg: rgb(0x1b1c20).into(),
                elevated_bg: rgb(0x23252b).into(),
                hover_bg: Hsla::from(rgb(0xffffff)).opacity(0.055),
                selected_bg: accent.opacity(0.14),
                border: Hsla::from(rgb(0xffffff)).opacity(0.085),
                border_strong: Hsla::from(rgb(0xffffff)).opacity(0.15),
                inset_highlight: Hsla::from(rgb(0xffffff)).opacity(0.06),
                skeleton_bg: Hsla::from(rgb(0xffffff)).opacity(0.09),
                text: rgb(0xf4f4f5).into(),
                text_muted: rgb(0xb6b6bf).into(),
                text_subtle: rgb(0x8c8c96).into(),
                accent,
                accent_fg: rgb(0x09090b).into(),
                accent_soft: accent.opacity(0.16),
                accent_text: rgb(0x67e8f9).into(),
                success,
                success_soft: success.opacity(0.16),
                amber,
                amber_soft: amber.opacity(0.16),
                danger,
                danger_soft: danger.opacity(0.16),
                file_image: rgb(0x38bdf8).into(),
                file_video: rgb(0xa78bfa).into(),
                file_audio: rgb(0xf472b6).into(),
                file_document: rgb(0xfbbf24).into(),
                file_code: rgb(0x34d399).into(),
                file_archive: rgb(0xfb923c).into(),
                scrim: Hsla::from(rgb(0x000000)).opacity(0.52),
                is_dark: true,
            }
        } else {
            let accent: Hsla = rgb(0x0e7490).into();
            let success: Hsla = rgb(0x047857).into();
            let amber: Hsla = rgb(0xb45309).into();
            let danger: Hsla = rgb(0xdc2626).into();
            Self {
                sidebar_bg: Hsla::from(rgb(0xeef1f6)).opacity(0.64),
                sidebar_selected: Hsla::from(rgb(0x0f172a)).opacity(0.08),
                card_bg: rgb(0xffffff).into(),
                elevated_bg: rgb(0xf6f7f9).into(),
                hover_bg: Hsla::from(rgb(0x0f172a)).opacity(0.045),
                selected_bg: accent.opacity(0.11),
                border: Hsla::from(rgb(0x0f172a)).opacity(0.09),
                border_strong: Hsla::from(rgb(0x0f172a)).opacity(0.16),
                inset_highlight: Hsla::from(rgb(0xffffff)).opacity(0.85),
                skeleton_bg: Hsla::from(rgb(0x0f172a)).opacity(0.12),
                text: rgb(0x1f2329).into(),
                text_muted: rgb(0x5b6472).into(),
                text_subtle: rgb(0x697280).into(),
                accent,
                accent_fg: rgb(0xffffff).into(),
                accent_soft: accent.opacity(0.12),
                accent_text: accent,
                success,
                success_soft: success.opacity(0.12),
                amber,
                amber_soft: amber.opacity(0.12),
                danger,
                danger_soft: danger.opacity(0.12),
                file_image: rgb(0x0369a1).into(),
                file_video: rgb(0x6d28d9).into(),
                file_audio: rgb(0xbe185d).into(),
                file_document: rgb(0xa16207).into(),
                file_code: rgb(0x047857).into(),
                file_archive: rgb(0xc2410c).into(),
                scrim: Hsla::from(rgb(0x0f172a)).opacity(0.32),
                is_dark: false,
            }
        }
    }

    /// Returns the active palette for `cx`, using a thread-local cache keyed by
    /// `(is_dark, accent)` so repeated reads inside views allocate zero heap
    /// memory.
    pub(crate) fn current(cx: &App) -> Self {
        let contrast = crate::theme::typography::current(cx).text_contrast;
        let (is_dark, accent) = if cx.has_global::<Theme>() {
            let theme = cx.theme();
            (theme.mode.is_dark(), theme.colors.button_primary)
        } else {
            (true, rgb(0x22d3ee).into())
        };
        PALETTE_CACHE.with(|cache| {
            if let Some((cached_key, palette)) = cache.get()
                && cached_key == (is_dark, accent, contrast)
            {
                return palette;
            }
            let palette = Self::for_mode(is_dark).with_text_contrast(contrast);
            cache.set(Some(((is_dark, accent, contrast), palette)));
            palette
        })
    }

    /// Re-tints only the secondary-copy tokens. Primary text keeps its
    /// contrast so a user preference never weakens body copy below AA.
    fn with_text_contrast(mut self, contrast: UiTextContrast) -> Self {
        if contrast == UiTextContrast::Standard {
            return self;
        }
        if self.is_dark {
            match contrast {
                UiTextContrast::Soft => {
                    self.text_muted = rgb(0x8e8e99).into();
                    self.text_subtle = rgb(0x6f6f79).into();
                }
                UiTextContrast::Strong => {
                    self.text_muted = rgb(0xc4c4cc).into();
                    self.text_subtle = rgb(0xa1a1aa).into();
                }
                UiTextContrast::Standard => {}
            }
        } else {
            match contrast {
                UiTextContrast::Soft => {
                    self.text_muted = rgb(0x6b7584).into();
                    self.text_subtle = rgb(0x8b94a1).into();
                }
                UiTextContrast::Strong => {
                    self.text_muted = rgb(0x424c5b).into();
                    self.text_subtle = rgb(0x596472).into();
                }
                UiTextContrast::Standard => {}
            }
        }
        self
    }

    /// Opaque amber warning surface for floating labels such as the interrupted
    /// transfer pill. Pre-composited over card_bg so content behind the floating
    /// element cannot show through, while keeping amber text at AA contrast.
    pub(crate) fn amber_surface(&self) -> Hsla {
        let tint = if self.is_dark { 0.16 } else { 0.07 };
        self.card_bg.blend(self.amber.opacity(tint))
    }

    /// WCAG 2.1 contrast ratio `(L_lighter + 0.05) / (L_darker + 0.05)` of `fg`
    /// painted over `bg`.
    ///
    /// Test-only by design: the WCAG 2.1 relative luminance / contrast math lives
    /// in the `tests` module below (V9-4A) so the accessibility gate owns exactly
    /// one implementation. This thin entry point keeps the cross-module assertion
    /// in `views/components/empty_state.rs` on that same code path; neither the
    /// shim nor the math is compiled into the shipped binary.
    #[cfg(test)]
    pub(crate) fn contrast_ratio(fg: Hsla, bg: Hsla) -> f32 {
        tests::contrast_ratio(fg, bg)
    }
}

/// Applies the Arc Floating Canvas semantic palette and radii to a `Theme`
/// instance so no `#0a0a0a` pitch-black cutouts or inverted `#262626` borders
/// remain in dark mode.
#[cfg(test)]
pub(crate) fn tune_theme(theme: &mut Theme) {
    tune_theme_with_contrast(theme, UiTextContrast::Standard);
}

fn tune_theme_with_contrast(theme: &mut Theme, contrast: UiTextContrast) {
    theme.radius = px(8.);
    theme.radius_lg = px(12.);

    let is_dark = theme.mode.is_dark();
    let p = Palette::for_mode(is_dark).with_text_contrast(contrast);
    let brand_hover: Hsla = if is_dark {
        rgb(0x67e8f9).into()
    } else {
        rgb(0x155e75).into()
    };

    theme.colors.background = p.card_bg;
    theme.colors.foreground = p.text;
    theme.colors.sidebar = p.sidebar_bg;
    theme.colors.sidebar_accent = p.sidebar_selected;
    theme.colors.sidebar_accent_foreground = p.text;
    theme.colors.sidebar_border = p.border;
    theme.colors.sidebar_foreground = p.text;
    theme.colors.sidebar_primary = p.accent;
    theme.colors.sidebar_primary_foreground = p.accent_fg;
    theme.colors.title_bar = p.card_bg;
    theme.colors.title_bar_border = p.border;
    theme.colors.status_bar = p.elevated_bg;
    theme.colors.status_bar_border = p.border;

    theme.colors.table = p.card_bg;
    theme.colors.table_head = p.elevated_bg;
    theme.colors.table_head_foreground = p.text_muted;
    theme.colors.table_hover = p.hover_bg;
    theme.colors.table_active = p.selected_bg;
    theme.colors.table_active_border = p.accent;
    theme.colors.table_even = p.card_bg;
    theme.colors.table_row_border = p.border;

    theme.colors.list = p.card_bg;
    theme.colors.list_head = p.elevated_bg;
    theme.colors.list_hover = p.hover_bg;
    theme.colors.list_active = p.selected_bg;
    theme.colors.list_active_border = p.accent;
    theme.colors.list_even = p.card_bg;
    theme.colors.list_highlight_foreground = p.accent_text;

    theme.colors.popover = p.elevated_bg;
    theme.colors.popover_foreground = p.text;
    theme.colors.accordion = p.card_bg;
    theme.colors.group_box = p.elevated_bg;
    theme.colors.group_box_foreground = p.text;
    theme.colors.tab_active = p.card_bg;
    theme.colors.tab_active_foreground = p.text;
    theme.colors.tab_bar = p.elevated_bg;
    theme.colors.tab_bar_segmented = p.elevated_bg;
    theme.colors.tab_foreground = p.text_muted;

    theme.colors.muted = p.elevated_bg;
    theme.colors.muted_foreground = p.text_muted;
    theme.colors.border = p.border;
    theme.colors.input = p.border_strong;
    theme.colors.ring = p.accent;
    theme.colors.selection = p.selected_bg;
    theme.colors.overlay = p.scrim;

    theme.colors.accent = p.hover_bg;
    theme.colors.accent_foreground = p.text;

    theme.colors.primary = p.accent;
    theme.colors.primary_hover = brand_hover;
    theme.colors.primary_active = p.accent;
    theme.colors.primary_foreground = p.accent_fg;

    theme.colors.button_primary = p.accent;
    theme.colors.button_primary_hover = brand_hover;
    theme.colors.button_primary_active = p.accent;
    theme.colors.button_primary_foreground = p.accent_fg;

    theme.colors.secondary = p.elevated_bg;
    theme.colors.secondary_hover = p.hover_bg;
    theme.colors.secondary_active = p.selected_bg;
    theme.colors.secondary_foreground = p.text;

    theme.colors.button_secondary = p.elevated_bg;
    theme.colors.button_secondary_hover = p.hover_bg;
    theme.colors.button_secondary_active = p.selected_bg;
    theme.colors.button_secondary_foreground = p.text;

    theme.colors.success = p.success;
    theme.colors.warning = p.amber;
    theme.colors.danger = p.danger;
}

/// Updates the global GPUI Kit `Theme` colors and tokens for the active mode.
/// Call on startup and after every light/dark mode change.
pub(crate) fn apply_theme_tuning(cx: &mut App) {
    let typography = crate::theme::typography::current(cx);
    Theme::update(cx, move |theme| {
        tune_theme_with_contrast(theme, typography.text_contrast);
        theme.font_size = typography.font_size.rem_px();
        theme.mono_font_size = typography.font_size.mono_px();
    });
}

/// Shared empty-state component using `Palette::current(cx)`.
pub(crate) fn empty_state(
    icon: IconName,
    title: impl Into<SharedString>,
    hint: Option<SharedString>,
    cx: &App,
) -> Div {
    let palette = Palette::current(cx);
    let mut this = v_flex()
        .w_full()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_2()
        .py_10()
        .child(Icon::new(icon).large().text_color(palette.text_subtle))
        .child(
            div()
                .text_sm()
                .font_medium()
                .text_color(palette.text)
                .child(title.into()),
        );
    if let Some(hint) = hint {
        this = this.child(
            div()
                .max_w(px(360.))
                .text_center()
                .text_xs()
                .text_color(palette.text_muted)
                .child(hint),
        );
    }
    this
}

#[cfg(test)]
mod tests {
    use super::{
        DOCK_MAX_HEIGHT, INSPECTOR_WIDTH, MIN_PANE_WIDTH, Palette, SEARCH_MODAL_WIDTH,
        SIDEBAR_WIDTH, TOOLBAR_HEIGHT, tabular_figures, tune_theme,
    };
    use gpui_kit::component::{Theme, ThemeColor, ThemeMode};
    use gpui_kit::{Hsla, Rgba, px, rgb};

    /// WCAG 2.1 AA minimum contrast for normal-size body text.
    const AA_BODY_TEXT: f32 = 4.5;
    /// WCAG 2.1 AA minimum contrast for large text (>= 18pt / 24px, or >= 14pt
    /// bold), icons and other non-text affordances drawn in a semantic hue.
    const AA_LARGE_TEXT: f32 = 3.0;

    /// sRGB channel (`0.0..=1.0`) to linear-light, WCAG 2.1 §relative luminance.
    fn linearize(channel: f32) -> f32 {
        let c = channel.clamp(0.0, 1.0);
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    /// WCAG 2.1 relative luminance `L` in `[0.0, 1.0]`, computed in plain Rust so
    /// the palette gate needs no contrast crate and no renderer math of its own.
    fn relative_luminance(color: Hsla) -> f32 {
        let rgba = Rgba::from(color);
        0.2126 * linearize(rgba.r) + 0.7152 * linearize(rgba.g) + 0.0722 * linearize(rgba.b)
    }

    /// WCAG 2.1 contrast ratio `(L_lighter + 0.05) / (L_darker + 0.05)`, i.e.
    /// `1.0` for identical colors up to `21.0` for black on white.
    ///
    /// A translucent foreground is first composited over `bg`, so the measured
    /// ratio is the one the user actually perceives rather than the raw token.
    pub(super) fn contrast_ratio(fg: Hsla, bg: Hsla) -> f32 {
        let composited_fg = if fg.a < 1.0 { bg.blend(fg) } else { fg };
        let l1 = relative_luminance(composited_fg);
        let l2 = relative_luminance(bg);
        let lighter = l1.max(l2);
        let darker = l1.min(l2);
        (lighter + 0.05) / (darker + 0.05)
    }

    /// Asserts `fg` clears `min` against `bg`, naming the token so a future
    /// palette tweak fails with the offender instead of a bare number.
    fn assert_contrast(label: &str, fg: Hsla, bg: Hsla, min: f32) {
        let ratio = contrast_ratio(fg, bg);
        assert!(
            ratio >= min,
            "{label} contrast {ratio:.2} < {min:.1} (WCAG 2.1 AA floor)"
        );
    }

    #[test]
    fn wcag_math_matches_published_reference_values() {
        let white: Hsla = rgb(0xffffff).into();
        let black: Hsla = rgb(0x000000).into();
        let mid_grey: Hsla = rgb(0x808080).into();
        let boundary: Hsla = rgb(0x767676).into();

        // `#808080` sits at the midpoint of the gamma curve, so its luminance is
        // ~0.216 rather than a naive 0.5.
        assert!((relative_luminance(white) - 1.0).abs() < 1e-4);
        assert!(relative_luminance(black).abs() < 1e-4);
        assert!((relative_luminance(mid_grey) - 0.2159).abs() < 0.001);

        // 21:1 is the highest ratio WCAG 2.1 defines; a color against itself is 1:1.
        assert!((contrast_ratio(white, black) - 21.0).abs() < 0.01);
        assert!((contrast_ratio(white, white) - 1.0).abs() < 1e-4);
        // `#767676` on white is the canonical "just clears 4.5:1" grey.
        assert!((contrast_ratio(boundary, white) - 4.54).abs() < 0.01);
        // The lighter/darker ordering must make the ratio symmetric.
        assert!((contrast_ratio(boundary, white) - contrast_ratio(white, boundary)).abs() < 1e-4);
    }

    #[test]
    fn translucent_foreground_is_composited_before_measuring() {
        let white: Hsla = rgb(0xffffff).into();
        let half_black = Hsla::from(rgb(0x000000)).opacity(0.5);

        // 50% black over white lands on mid-grey (~3.98:1), nowhere near the
        // 21:1 the raw token would score if alpha were ignored.
        let composited = contrast_ratio(half_black, white);
        assert!(
            (composited - 3.98).abs() < 0.01,
            "composited 50% black/white contrast {composited:.3}"
        );
        assert!(composited < contrast_ratio(rgb(0x000000).into(), white));
    }

    #[test]
    fn core_body_text_meets_wcag_aa_on_card_bg() {
        for is_dark in [true, false] {
            let p = Palette::for_mode(is_dark);
            let mode = if is_dark { "dark" } else { "light" };
            for (token, color) in [
                ("text", p.text),
                ("text_muted", p.text_muted),
                ("accent_text", p.accent_text),
            ] {
                assert_contrast(
                    &format!("{mode} {token}/card_bg"),
                    color,
                    p.card_bg,
                    AA_BODY_TEXT,
                );
            }
        }
    }

    /// The `>= 3.0:1` floor is the AA bar for icons and large text; the stricter
    /// `>= 4.5:1` normal-text regression for these same tokens stays in
    /// `dark_and_light_palettes_meet_wcag_aa_contrast` so shipping a value that
    /// only clears the icon bar cannot go unnoticed.
    #[test]
    fn semantic_colors_clear_wcag_aa_for_icons_and_large_text() {
        for is_dark in [true, false] {
            let p = Palette::for_mode(is_dark);
            let mode = if is_dark { "dark" } else { "light" };
            for (token, color) in [
                ("success", p.success),
                ("amber", p.amber),
                ("danger", p.danger),
                ("file_image", p.file_image),
                ("file_video", p.file_video),
                ("file_audio", p.file_audio),
                ("file_document", p.file_document),
                ("file_code", p.file_code),
                ("file_archive", p.file_archive),
            ] {
                assert_contrast(
                    &format!("{mode} {token}/card_bg"),
                    color,
                    p.card_bg,
                    AA_LARGE_TEXT,
                );
            }
        }
    }

    #[test]
    fn dark_and_light_palettes_meet_wcag_aa_contrast() {
        for is_dark in [true, false] {
            let p = Palette::for_mode(is_dark);
            let mode_name = if is_dark { "dark" } else { "light" };

            let text_cr = Palette::contrast_ratio(p.text, p.card_bg);
            assert!(
                text_cr >= 4.5,
                "{mode_name} text/card_bg contrast {text_cr:.2} < 4.5"
            );

            let muted_cr = Palette::contrast_ratio(p.text_muted, p.card_bg);
            assert!(
                muted_cr >= 4.5,
                "{mode_name} text_muted/card_bg contrast {muted_cr:.2} < 4.5"
            );

            let accent_cr = Palette::contrast_ratio(p.accent_fg, p.accent);
            assert!(
                accent_cr >= 4.5,
                "{mode_name} accent_fg/accent contrast {accent_cr:.2} < 4.5"
            );

            let success_cr = Palette::contrast_ratio(p.success, p.card_bg);
            assert!(
                success_cr >= 4.5,
                "{mode_name} success/card_bg contrast {success_cr:.2} < 4.5"
            );

            let amber_cr = Palette::contrast_ratio(p.amber, p.card_bg);
            assert!(
                amber_cr >= 4.5,
                "{mode_name} amber/card_bg contrast {amber_cr:.2} < 4.5"
            );

            let danger_cr = Palette::contrast_ratio(p.danger, p.card_bg);
            assert!(
                danger_cr >= 4.5,
                "{mode_name} danger/card_bg contrast {danger_cr:.2} < 4.5"
            );
        }

        let dark = Palette::for_mode(true);
        assert_eq!(dark.accent, Hsla::from(rgb(0x22d3ee)));
        assert_eq!(dark.accent_fg, Hsla::from(rgb(0x09090b)));
        assert!(Palette::contrast_ratio(dark.accent_fg, dark.accent) > 11.0);

        let light = Palette::for_mode(false);
        assert_eq!(light.accent, Hsla::from(rgb(0x0e7490)));
        assert_eq!(light.accent_fg, Hsla::from(rgb(0xffffff)));
        assert!(Palette::contrast_ratio(light.accent_fg, light.accent) > 5.3);
        for palette in [dark, light] {
            for color in [
                palette.file_image,
                palette.file_video,
                palette.file_audio,
                palette.file_document,
                palette.file_code,
                palette.file_archive,
            ] {
                assert!(
                    Palette::contrast_ratio(color, palette.card_bg) >= 4.5,
                    "file semantic color contrast must remain readable"
                );
            }
        }
    }

    #[test]
    fn amber_warning_surface_is_opaque_and_keeps_aa_text_contrast() {
        for is_dark in [true, false] {
            let palette = Palette::for_mode(is_dark);
            let surface = palette.amber_surface();
            assert!(
                surface.a >= 0.999,
                "warning surface must be opaque (alpha {})",
                surface.a
            );
            assert_contrast("amber/amber_surface", palette.amber, surface, AA_BODY_TEXT);
        }
    }

    #[test]
    fn dark_surface_hierarchy_is_never_inverted() {
        let dark = Palette::for_mode(true);
        let pitch_black: Hsla = rgb(0x0a0a0a).into();
        assert_ne!(dark.card_bg, pitch_black);
        assert_ne!(dark.elevated_bg, pitch_black);
        assert!(
            dark.elevated_bg.l > dark.card_bg.l,
            "dark elevated_bg lightness ({}) must exceed card_bg lightness ({})",
            dark.elevated_bg.l,
            dark.card_bg.l
        );
        // A skeleton block has to be visible against the row background and
        // still weaker than the border that separates real content.
        assert!(
            dark.skeleton_bg.a > dark.border.a && dark.skeleton_bg.a < dark.border_strong.a,
            "skeleton_bg alpha must sit between border and border_strong"
        );
        let light = Palette::for_mode(false);
        assert!(
            light.skeleton_bg.a > light.border.a && light.skeleton_bg.a < light.border_strong.a,
            "light skeleton_bg alpha must sit between border and border_strong"
        );

        let mut theme = Theme::from(ThemeColor::dark().as_ref());
        theme.mode = ThemeMode::Dark;
        tune_theme(&mut theme);

        assert_eq!(theme.radius, px(8.));
        assert_eq!(theme.radius_lg, px(12.));
        for (name, color) in [
            ("background", theme.colors.background),
            ("table", theme.colors.table),
            ("list", theme.colors.list),
            ("popover", theme.colors.popover),
            ("muted", theme.colors.muted),
            ("sidebar", theme.colors.sidebar),
            ("title_bar", theme.colors.title_bar),
        ] {
            assert_ne!(
                color, pitch_black,
                "dark theme {name} must not remain #0a0a0a"
            );
        }
    }

    #[test]
    fn layout_constants_and_tabular_figures_match_spec() {
        assert_eq!(TOOLBAR_HEIGHT, px(44.));
        assert_eq!(SIDEBAR_WIDTH, px(220.));
        assert_eq!(INSPECTOR_WIDTH, px(280.));
        assert_eq!(SEARCH_MODAL_WIDTH, px(640.));
        assert_eq!(MIN_PANE_WIDTH, px(320.));
        assert_eq!(DOCK_MAX_HEIGHT, px(320.));

        let features = tabular_figures();
        assert!(
            features
                .tag_value_list()
                .iter()
                .any(|(tag, val)| tag == "tnum" && *val == 1)
        );
    }
}
