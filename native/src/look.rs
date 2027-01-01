//! The user's two colours, made into every colour the interface draws with.

use shiver_core::model::{Colors, rgb};

type Rgb = [u8; 3];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Look {
    pub dark: bool,
    pub ground: Rgb,
    pub rail: Rgb,
    pub panel: Rgb,
    pub raised: Rgb,
    pub hover: Rgb,
    pub line: Rgb,
    pub text: Rgb,
    pub dim: Rgb,
    pub accent: Rgb,
    pub on_accent: Rgb,
    pub danger: Rgb,
    /// `@someone`, yellow as in Sharkord
    pub mention: Rgb,
}

pub struct Preset {
    pub id: &'static str,
    pub label: &'static str,
    pub colors: Colors,
}

/// Every Shiver's two, and two of this one's own.
pub fn presets() -> [Preset; 4] {
    let plain = |theme: &str, accent: &str| Colors {
        theme_color: theme.into(),
        accent_color: accent.into(),
        ..Colors::default()
    };

    [
        Preset { id: "sharkord", label: "Sharkord", colors: Colors::default() },
        Preset {
            id: "cord",
            label: "Cord-like",
            // `BUILT_IN_PRESETS` in shared/web/settings.ts
            colors: Colors {
                text_color: Some("#efeff1".into()),
                accent_text_color: Some("#efeff1".into()),
                sidebar_color: Some("#121214".into()),
                ..plain("#1a1a1e", "#efeff1")
            },
        },
        Preset { id: "deep", label: "Deep water", colors: plain("#0e171c", "#8fd8e8") },
        Preset { id: "paper", label: "Paper", colors: plain("#ffffff", "#1f6f8b") },
    ]
}

const INK: Rgb = [0x17, 0x17, 0x17];
const SNOW: Rgb = [0xfa, 0xfa, 0xfa];

fn mix(from: Rgb, to: Rgb, share: f32) -> Rgb {
    std::array::from_fn(|index| {
        let (from, to) = (f32::from(from[index]), f32::from(to[index]));

        (from + (to - from) * share).round() as u8
    })
}

fn luminance(color: Rgb) -> f32 {
    let [r, g, b] = color.map(|part| {
        let part = f32::from(part) / 255.0;

        if part <= 0.040_45 { part / 12.92 } else { ((part + 0.055) / 1.055).powf(2.4) }
    });

    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// WCAG's contrast ratio, 1 to 21.
fn contrast(one: Rgb, other: Rgb) -> f32 {
    let (one, other) = (luminance(one), luminance(other));

    (one.max(other) + 0.05) / (one.min(other) + 0.05)
}

/// `color`, moved towards `text` until it can be read on `ground`.
fn readable(color: Rgb, ground: Rgb, text: Rgb, least: f32) -> Rgb {
    (0..=10)
        .map(|step| mix(color, text, step as f32 / 10.0))
        .find(|color| contrast(*color, ground) >= least)
        .unwrap_or(text)
}

fn better(ground: Rgb) -> Rgb {
    if contrast(SNOW, ground) >= contrast(INK, ground) { SNOW } else { INK }
}

impl Look {
    pub fn of(colors: &Colors) -> Self {
        let ground = rgb(&colors.theme_color).unwrap_or(INK);
        let text = readable(
            colors.text_color.as_deref().and_then(rgb).unwrap_or_else(|| better(ground)),
            ground,
            better(ground),
            4.5,
        );
        let dark = luminance(ground) < 0.2;
        let accent =
            readable(rgb(&colors.accent_color).unwrap_or(text), ground, better(ground), 3.0);

        // the shares that make Sharkord's own surfaces out of its two colours
        let side = colors
            .sidebar_color
            .as_deref()
            .and_then(rgb)
            .unwrap_or_else(|| mix(ground, text, 0.054));

        Self {
            dark,
            ground,
            rail: side,
            panel: side,
            raised: mix(ground, text, 0.117),
            hover: mix(ground, text, 0.171),
            line: mix(ground, text, 0.105),
            text,
            dim: readable(mix(ground, text, 0.63), ground, text, 4.5),
            accent,
            on_accent: better(accent),
            danger: readable(
                if dark { [0xff, 0x64, 0x67] } else { [0xc1, 0x00, 0x07] },
                ground,
                text,
                4.5,
            ),
            mention: readable(
                if dark { [0xff, 0xf0, 0x85] } else { [0x89, 0x4b, 0x00] },
                ground,
                text,
                4.5,
            ),
        }
    }
}

pub fn hex([r, g, b]: Rgb) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_preset_can_be_read() {
        for preset in presets() {
            let look = Look::of(&preset.colors);

            for surface in [look.ground, look.panel] {
                assert!(contrast(look.text, surface) >= 7.0, "{}", preset.id);
                assert!(contrast(look.dim, surface) >= 4.2, "{}", preset.id);
            }

            assert!(contrast(look.on_accent, look.accent) >= 4.5, "{}", preset.id);
        }
    }

    #[test]
    fn the_default_is_sharkords_own_dark_theme() {
        let look = Look::of(&Colors::default());
        let near = |one: Rgb, other: Rgb| {
            one.iter().zip(other).all(|(one, other)| one.abs_diff(other) <= 2)
        };

        // `:root` in desktop/src/styles.css
        assert!(near(look.panel, [0x17; 3]), "{:?}", look.panel);
        assert!(near(look.raised, [0x26; 3]), "{:?}", look.raised);
        assert!(near(look.hover, [0x33; 3]), "{:?}", look.hover);
        assert!(near(look.dim, [0xa1; 3]), "{:?}", look.dim);
        assert_eq!((look.text, look.on_accent), (SNOW, INK));
    }

    #[test]
    fn colours_that_would_vanish_are_moved() {
        let look = Look::of(&Colors {
            theme_color: "#202020".into(),
            accent_color: "#212121".into(),
            text_color: Some("#222222".into()),
            ..Colors::default()
        });

        assert!(contrast(look.accent, look.ground) >= 3.0);
        assert!(contrast(look.text, look.ground) >= 4.5);
    }
}
