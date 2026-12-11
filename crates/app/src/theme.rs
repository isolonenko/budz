//! Dark theme tokens. Flat surfaces, one accent.

use gpui::Rgba;

const fn hex(v: u32) -> Rgba {
    Rgba {
        r: ((v >> 16) & 0xff) as f32 / 255.,
        g: ((v >> 8) & 0xff) as f32 / 255.,
        b: (v & 0xff) as f32 / 255.,
        a: 1.,
    }
}

const fn hexa(v: u32, a: f32) -> Rgba {
    let c = hex(v);
    Rgba { a, ..c }
}

pub const BG_RAIL: Rgba = hex(0x0e1013);
pub const BG_SIDEBAR: Rgba = hex(0x15181c);
pub const BG_MAIN: Rgba = hex(0x1b1f24);
pub const BG_INPUT: Rgba = hex(0x23282e);
pub const BG_HOVER: Rgba = hex(0x2a3037);
pub const BG_ACTIVE: Rgba = hex(0x323942);
pub const BORDER: Rgba = hex(0x2c3138);
pub const OVERLAY: Rgba = hexa(0x000000, 0.55);

pub const TEXT: Rgba = hex(0xe3e6ea);
pub const TEXT_DIM: Rgba = hex(0xa4abb4);
pub const TEXT_MUTED: Rgba = hex(0x6b737d);

pub const ACCENT: Rgba = hex(0x5fb3a1);
pub const ACCENT_TEXT: Rgba = hex(0x0e1013);
pub const SELECTION: Rgba = hexa(0x5fb3a1, 0.3);
pub const ONLINE: Rgba = hex(0x6cc070);
pub const ERROR: Rgba = hex(0xe06c6c);

/// Stable per-user color for names and avatars.
pub fn user_color(key: &[u8; 32]) -> Rgba {
    const PALETTE: [Rgba; 8] = [
        hex(0xe5a46b),
        hex(0x8fb8e8),
        hex(0xc79be0),
        hex(0x7fcfa5),
        hex(0xe88f9e),
        hex(0xd9c76f),
        hex(0x6fc6d9),
        hex(0xb0b8c4),
    ];
    PALETTE[key[0] as usize % PALETTE.len()]
}
