//! Design tokens from design/SPEC.md, converted from oklch to sRGB.
//!
//! The active [`Theme`] is a GPUI global; read it with `cx.theme()`.

use gpui::{App, Global, Hsla, Rgba};

const fn hex(v: u32) -> Rgba {
    Rgba {
        r: ((v >> 16) & 0xff) as f32 / 255.,
        g: ((v >> 8) & 0xff) as f32 / 255.,
        b: (v & 0xff) as f32 / 255.,
        a: 1.,
    }
}

const fn alpha(c: Rgba, a: f32) -> Rgba {
    Rgba { a, ..c }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Dark,
    Light,
    System,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Accent {
    Lime,
    Pink,
    Sky,
    Lilac,
    Amber,
}

impl Accent {
    pub const ALL: [Accent; 5] = [Self::Lime, Self::Pink, Self::Sky, Self::Lilac, Self::Amber];

    pub fn key(self) -> &'static str {
        match self {
            Self::Lime => "lime",
            Self::Pink => "pink",
            Self::Sky => "sky",
            Self::Lilac => "lilac",
            Self::Amber => "amber",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.key() == s)
    }

    /// (accent, hover, soft-alpha, text) for dark and light.
    fn colors(self, dark: bool) -> (Rgba, Rgba, f32, Rgba) {
        match (self, dark) {
            (Self::Lime, true) => (hex(0xa0c849), hex(0xb0d95b), 0.15, hex(0xb5db6d)),
            (Self::Lime, false) => (hex(0x93bc2d), hex(0x86af17), 0.2, hex(0x4f7100)),
            (Self::Pink, true) => (hex(0xf990c4), hex(0xffa0d4), 0.15, hex(0xffa8d6)),
            (Self::Pink, false) => (hex(0xf080b8), hex(0xe274ab), 0.2, hex(0x9b3b6e)),
            (Self::Sky, true) => (hex(0x59c5f5), hex(0x6ad6ff), 0.15, hex(0x7ad8ff)),
            (Self::Sky, false) => (hex(0x3bb9ed), hex(0x28acdf), 0.2, hex(0x006e9a)),
            (Self::Lilac, true) => (hex(0xcba1fa), hex(0xdbb1ff), 0.15, hex(0xdcb7ff)),
            (Self::Lilac, false) => (hex(0xbf93f1), hex(0xb386e4), 0.2, hex(0x754d9e)),
            (Self::Amber, true) => (hex(0xeba941), hex(0xfcb953), 0.15, hex(0xfabe66)),
            (Self::Amber, false) => (hex(0xe19b1b), hex(0xd48e00), 0.2, hex(0x905300)),
        }
    }

    /// Swatch shown in settings (the dark-theme accent).
    pub fn swatch(self) -> Rgba {
        self.colors(true).0
    }
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct Theme {
    pub dark: bool,
    pub accent_kind: Accent,
    pub bg0: Rgba,
    pub bg1: Rgba,
    pub bg2: Rgba,
    pub bg3: Rgba,
    pub bg_hover: Rgba,
    pub bg_hover_soft: Rgba,
    pub bg_active: Rgba,
    pub border: Rgba,
    pub border_strong: Rgba,
    pub text: Rgba,
    pub text2: Rgba,
    pub text3: Rgba,
    pub accent: Rgba,
    pub accent_hover: Rgba,
    pub accent_fg: Rgba,
    pub accent_soft: Rgba,
    pub accent_text: Rgba,
    pub ok: Rgba,
    pub ok_soft: Rgba,
    pub danger: Rgba,
    pub danger_soft: Rgba,
    pub danger_text: Rgba,
    pub scrim: Rgba,
    pub shadow: Hsla,
}

impl Theme {
    pub fn new(dark: bool, accent_kind: Accent) -> Self {
        let (accent, accent_hover, soft, accent_text) = accent_kind.colors(dark);
        let accent_soft = alpha(accent, soft);
        if dark {
            Self {
                dark,
                accent_kind,
                bg0: hex(0x100e0c),
                bg1: hex(0x171412),
                bg2: hex(0x1d1a18),
                bg3: hex(0x25221f),
                bg_hover: hex(0x292623),
                bg_hover_soft: hex(0x201d1b),
                bg_active: hex(0x322e2b),
                border: hex(0x2e2b28),
                border_strong: hex(0x433f3c),
                text: hex(0xeeebe5),
                text2: hex(0xb8b3ad),
                text3: hex(0x8a8580),
                accent,
                accent_hover,
                accent_fg: hex(0x211608),
                accent_soft,
                accent_text,
                ok: hex(0x6fc884),
                ok_soft: alpha(hex(0x6fc884), 0.12),
                danger: hex(0xe86154),
                danger_soft: alpha(hex(0xe86154), 0.15),
                danger_text: hex(0xfb998c),
                scrim: alpha(hex(0x020201), 0.62),
                shadow: alpha(hex(0x000000), 0.45).into(),
            }
        } else {
            Self {
                dark,
                accent_kind,
                bg0: hex(0xe5e2df),
                bg1: hex(0xf0edea),
                bg2: hex(0xfcfbf9),
                bg3: hex(0xf3f1ee),
                bg_hover: hex(0xe9e6e2),
                bg_hover_soft: hex(0xf6f4f2),
                bg_active: hex(0xe0dbd7),
                border: hex(0xdcd8d5),
                border_strong: hex(0xc1bdb8),
                text: hex(0x1e1a16),
                text2: hex(0x514c48),
                text3: hex(0x6d6863),
                accent,
                accent_hover,
                accent_fg: hex(0x211608),
                accent_soft,
                accent_text,
                ok: hex(0x319751),
                ok_soft: alpha(hex(0x319751), 0.12),
                danger: hex(0xd33c33),
                danger_soft: alpha(hex(0xd33c33), 0.1),
                danger_text: hex(0xb3241f),
                scrim: alpha(hex(0x25211d), 0.35),
                shadow: alpha(hex(0x3a2a1a), 0.18).into(),
            }
        }
    }
}

impl Global for Theme {}

pub trait ActiveTheme {
    fn theme(&self) -> &Theme;
}

impl ActiveTheme for App {
    fn theme(&self) -> &Theme {
        self.global::<Theme>()
    }
}

/// oklch → sRGB (used for per-user and per-space hues).
pub fn oklch(l: f32, c: f32, h: f32) -> Rgba {
    let (a, b) = (c * h.to_radians().cos(), c * h.to_radians().sin());
    let l_ = l + 0.396_337_8 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_35 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;
    let (l3, m3, s3) = (l_.powi(3), m_.powi(3), s_.powi(3));
    let enc = |x: f32| {
        let x = x.clamp(0., 1.);
        if x <= 0.003_130_8 {
            12.92 * x
        } else {
            1.055 * x.powf(1. / 2.4) - 0.055
        }
    };
    Rgba {
        r: enc(4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_94 * s3),
        g: enc(-1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_38 * s3),
        b: enc(-0.004_196_086 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3),
        a: 1.,
    }
}

pub fn avatar_bg(hue: u16) -> Rgba {
    oklch(0.58, 0.1, hue as f32)
}

pub fn avatar_fg(hue: u16) -> Rgba {
    oklch(0.97, 0.02, hue as f32)
}

pub fn pattern_on(hue: u16) -> Rgba {
    oklch(0.9, 0.07, hue as f32)
}

/// Fallback hue for someone who hasn't announced one: derived from their key.
pub fn hue_for_key(key: &[u8; 32]) -> u16 {
    (u16::from(key[0]) << 8 | u16::from(key[1])) % 360
}

/// Space tile hue: FNV-1a 32 of the name, as in the prototype.
pub fn hue_for_name(name: &str) -> u16 {
    let mut h: u32 = 2_166_136_261;
    for b in name.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(16_777_619);
    }
    (h % 360) as u16
}

/// Layout length in design pixels, scaled with the interface size.
///
/// Everything in the UI is sized in rems (16 design px = 1 rem), and the
/// window's rem size is set from Settings › Appearance › Interface size, so
/// one setting scales text, spacing and controls together. Use `gpui::px`
/// only for real screen pixels (painting, window geometry).
pub fn px(v: f32) -> gpui::Rems {
    gpui::rems(v / 16.)
}
