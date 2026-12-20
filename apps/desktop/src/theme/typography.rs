//! User-adjustable typography tokens shared by the whole shell.
//!
//! A global `TypographyPrefs` is installed once at startup and updated from
//! Settings. The root plugin reads it for font weight and line height, the
//! theme tuning reads it for the base rem size, and the palette reads it for
//! secondary-text contrast.

use gpui_kit::*;

/// Base UI font size, expressed as the root rem.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum UiFontSize {
    Compact,
    #[default]
    Standard,
    Large,
    ExtraLarge,
}

impl UiFontSize {
    pub(crate) const ALL: [Self; 4] =
        [Self::Compact, Self::Standard, Self::Large, Self::ExtraLarge];

    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Standard => "standard",
            Self::Large => "large",
            Self::ExtraLarge => "extra-large",
        }
    }

    pub(crate) fn from_key(key: &str) -> Option<Self> {
        match key {
            "compact" => Some(Self::Compact),
            "standard" => Some(Self::Standard),
            "large" => Some(Self::Large),
            "extra-large" => Some(Self::ExtraLarge),
            _ => None,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Compact => "紧凑 14px",
            Self::Standard => "标准 16px",
            Self::Large => "较大 17px",
            Self::ExtraLarge => "特大 18px",
        }
    }

    pub(crate) fn rem_px(self) -> Pixels {
        px(match self {
            Self::Compact => 14.,
            Self::Standard => 16.,
            Self::Large => 17.,
            Self::ExtraLarge => 18.,
        })
    }

    pub(crate) fn mono_px(self) -> Pixels {
        px(13. * (f32::from(self.rem_px()) / 16.))
    }
}

/// Global font weight applied to root text. Components may still opt into a
/// heavier weight for emphasis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum UiFontWeight {
    #[default]
    Regular,
    Medium,
    Semibold,
}

impl UiFontWeight {
    pub(crate) const ALL: [Self; 3] = [Self::Regular, Self::Medium, Self::Semibold];

    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Regular => "regular",
            Self::Medium => "medium",
            Self::Semibold => "semibold",
        }
    }

    pub(crate) fn from_key(key: &str) -> Option<Self> {
        match key {
            "regular" => Some(Self::Regular),
            "medium" => Some(Self::Medium),
            "semibold" => Some(Self::Semibold),
            _ => None,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Regular => "常规",
            Self::Medium => "中等",
            Self::Semibold => "半粗",
        }
    }

    pub(crate) fn weight(self) -> FontWeight {
        match self {
            Self::Regular => FontWeight::NORMAL,
            Self::Medium => FontWeight::MEDIUM,
            Self::Semibold => FontWeight::SEMIBOLD,
        }
    }
}

/// Contrast of secondary and muted copy. Primary body text is unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum UiTextContrast {
    Soft,
    #[default]
    Standard,
    Strong,
}

impl UiTextContrast {
    pub(crate) const ALL: [Self; 3] = [Self::Soft, Self::Standard, Self::Strong];

    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Soft => "soft",
            Self::Standard => "standard",
            Self::Strong => "strong",
        }
    }

    pub(crate) fn from_key(key: &str) -> Option<Self> {
        match key {
            "soft" => Some(Self::Soft),
            "standard" => Some(Self::Standard),
            "strong" => Some(Self::Strong),
            _ => None,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Soft => "柔和",
            Self::Standard => "标准",
            Self::Strong => "清晰",
        }
    }
}

/// The complete advanced-appearance preference set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct TypographyPrefs {
    pub font_size: UiFontSize,
    pub font_weight: UiFontWeight,
    pub text_contrast: UiTextContrast,
}

impl Global for TypographyPrefs {}

/// Make `prefs` the process-wide typography source. Callers still need to run
/// the theme refresh so rem sizes and cached palettes are rebuilt.
pub(crate) fn install(cx: &mut App, prefs: TypographyPrefs) {
    cx.set_global(prefs);
}

pub(crate) fn current(cx: &App) -> TypographyPrefs {
    cx.try_global::<TypographyPrefs>()
        .copied()
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{UiFontSize, UiFontWeight, UiTextContrast};
    use gpui_kit::px;

    #[test]
    fn every_option_round_trips_through_its_persisted_key() {
        for size in UiFontSize::ALL {
            assert_eq!(UiFontSize::from_key(size.key()), Some(size));
        }
        for weight in UiFontWeight::ALL {
            assert_eq!(UiFontWeight::from_key(weight.key()), Some(weight));
        }
        for contrast in UiTextContrast::ALL {
            assert_eq!(UiTextContrast::from_key(contrast.key()), Some(contrast));
        }
        assert!(UiFontSize::from_key("huge").is_none());
    }

    #[test]
    fn font_scale_keeps_mono_proportional() {
        assert_eq!(UiFontSize::Compact.rem_px(), px(14.));
        assert_eq!(UiFontSize::Standard.rem_px(), px(16.));
        assert_eq!(UiFontSize::Standard.mono_px(), px(13.));
        assert!(UiFontSize::ExtraLarge.mono_px() > UiFontSize::Standard.mono_px());
    }
}
