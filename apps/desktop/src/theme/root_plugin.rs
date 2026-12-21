//! Post-registered `OlyvoRootPlugin` overriding `WindowState`'s opaque root
//! background so macOS `WindowBackgroundAppearance::Blurred` vibrancy shines
//! through, while locking line-height (`1.4`) and `PingFang SC` font fallback.

use gpui_kit::base::{Root, RootPlugin};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;

/// Platform-aware CJK fallback stack. The first installed family wins; the
/// primary Latin face still comes from the GPUI theme's system UI font.
pub(crate) const FONT_FALLBACKS: [&str; 6] = [
    "PingFang SC",
    "Noto Sans SC",
    "Source Han Sans SC",
    "Microsoft YaHei UI",
    "Microsoft YaHei",
    "Hiragino Sans GB",
];

/// Presentation plugin registered **after** `gpui_kit::init(cx)` so its `style`
/// hook runs after `gpui_component`'s `WindowState` plugin.
pub(crate) struct OlyvoRootPlugin;

impl OlyvoRootPlugin {
    pub(crate) fn new(_window: &mut Window, _cx: &mut Context<Self>) -> Self {
        Self
    }

    pub(crate) fn root_style_refinement() -> StyleRefinement {
        let mut refinement = StyleRefinement::default()
            .bg(transparent_black())
            .line_height(relative(1.4));
        refinement.text.font_fallbacks = Some(FontFallbacks::from_fonts(
            FONT_FALLBACKS.into_iter().map(str::to_owned).collect(),
        ));
        refinement
    }
}

impl Render for OlyvoRootPlugin {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl RootPlugin for OlyvoRootPlugin {
    fn prepare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.set_rem_size(cx.theme().font_size);
    }

    fn style(&self, surface: &mut Stateful<Div>, _window: &mut Window, cx: &mut App) {
        use gpui_kit::Refineable as _;
        let mut refinement = Self::root_style_refinement();
        refinement.text.font_weight =
            Some(crate::theme::typography::current(cx).font_weight.weight());
        surface.style().refine(&refinement);
    }
}

/// Registers [`OlyvoRootPlugin`] with the `gpui_kit::base::Root` plugin
/// registry. Must be called strictly **after** `gpui_kit::init(cx)`.
pub(crate) fn register_root_plugin(cx: &mut App) {
    Root::register_plugin::<OlyvoRootPlugin>(cx, OlyvoRootPlugin::new);
}

#[cfg(test)]
mod tests {
    use super::OlyvoRootPlugin;
    use gpui_kit::{DefiniteLength, Fill, transparent_black};

    #[test]
    fn root_style_refinement_enables_transparency_line_height_and_cjk_fallback_stack() {
        let style = OlyvoRootPlugin::root_style_refinement();
        assert_eq!(
            style.background,
            Some(Fill::Color(transparent_black().into()))
        );
        assert_eq!(style.text.line_height, Some(DefiniteLength::Fraction(1.4)));
        let fallbacks = style
            .text
            .font_fallbacks
            .as_ref()
            .expect("font_fallbacks must be configured");
        let expected: Vec<String> = super::FONT_FALLBACKS
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        assert_eq!(fallbacks.fallback_list(), expected.as_slice());
    }
}
