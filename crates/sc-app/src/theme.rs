use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{OnceLock, RwLock};

use iced::font::{Family, Stretch, Style, Weight};
use iced::gradient::Linear;
use iced::overlay::menu;
use iced::theme::{Base, Palette};
use iced::widget::{button, container, pick_list, scrollable, slider, text_input, toggler};
use iced::border::Radius;
use iced::{Background, Border, Color, Font, Gradient, Radians, Shadow, Theme};
use sc_model::ThemeMode;

pub const FONT_REGULAR: Font = Font {
    family: Family::Name("Inter"),
    weight: Weight::Normal,
    stretch: Stretch::Normal,
    style: Style::Normal,
};

pub const FONT_MEDIUM: Font = Font {
    family: Family::Name("Inter"),
    weight: Weight::Medium,
    stretch: Stretch::Normal,
    style: Style::Normal,
};

pub const FONT_SEMIBOLD: Font = Font {
    family: Family::Name("Inter"),
    weight: Weight::Semibold,
    stretch: Stretch::Normal,
    style: Style::Normal,
};

pub const FONT_BOLD: Font = Font {
    family: Family::Name("Inter"),
    weight: Weight::Bold,
    stretch: Stretch::Normal,
    style: Style::Normal,
};

const fn rgb(hex: u32) -> Color {
    Color::from_rgb(
        ((hex >> 16) & 0xff) as f32 / 255.0,
        ((hex >> 8) & 0xff) as f32 / 255.0,
        (hex & 0xff) as f32 / 255.0,
    )
}

#[derive(Debug, Clone, Copy)]
pub struct ThemePalette {
    pub is_light: bool,
    pub is_glass: bool,
    pub bg_base: Color,
    pub bg_top_tint: Color,
    pub bg_island: Color,
    pub bg_surface: Color,
    pub bg_elevated: Color,
    pub bg_dock: Color,
    pub border_subtle: Color,
    pub border_strong: Color,
    pub text_primary: Color,
    pub text_muted: Color,
    pub accent: Color,
    pub on_accent: Color,
    pub play_cta_bg: Color,
    pub play_cta_fg: Color,
    pub success: Color,
    pub warning: Color,
    pub danger: Color,
    pub hover_rgb: (f32, f32, f32),
    pub likes_grad: (Color, Color),
}

impl ThemePalette {
    pub const fn overlay(&self, alpha: f32) -> Color {
        Color {
            r: self.hover_rgb.0,
            g: self.hover_rgb.1,
            b: self.hover_rgb.2,
            a: alpha,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PaletteOverride {
    pub bg_base: Option<Color>,
    pub bg_island: Option<Color>,
    pub bg_surface: Option<Color>,
    pub bg_elevated: Option<Color>,
    pub text_primary: Option<Color>,
    pub text_muted: Option<Color>,
    pub accent: Option<Color>,
}

static HAS_PALETTE_OVERRIDE: AtomicBool = AtomicBool::new(false);
static PALETTE_OVERRIDE: OnceLock<RwLock<Option<PaletteOverride>>> = OnceLock::new();
static OVERRIDE_PALETTE_CACHE: OnceLock<RwLock<Option<(ThemeMode, ThemePalette)>>> =
    OnceLock::new();

fn palette_override_cell() -> &'static RwLock<Option<PaletteOverride>> {
    PALETTE_OVERRIDE.get_or_init(|| RwLock::new(None))
}

fn override_palette_cache_cell() -> &'static RwLock<Option<(ThemeMode, ThemePalette)>> {
    OVERRIDE_PALETTE_CACHE.get_or_init(|| RwLock::new(None))
}

pub fn set_palette_override(ov: Option<PaletteOverride>) {
    let has = ov.is_some();
    let mut guard = palette_override_cell()
        .write()
        .unwrap_or_else(|e| e.into_inner());
    *guard = ov;
    drop(guard);
    let mut cache = override_palette_cache_cell()
        .write()
        .unwrap_or_else(|e| e.into_inner());
    *cache = None;
    HAS_PALETTE_OVERRIDE.store(has, Ordering::Release);
}

pub fn active_palette_override() -> Option<PaletteOverride> {
    palette_override_cell()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

pub fn parse_hex_color(raw: &str) -> Option<Color> {
    let trimmed = raw.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some(Color::from_rgb8(r, g, b))
}

fn relative_luminance(c: Color) -> f32 {
    0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b
}

fn srgb_to_linear(ch: f32) -> f32 {
    let c = ch.clamp(0.0, 1.0);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn wcag_luminance(c: Color) -> f32 {
    0.2126 * srgb_to_linear(c.r) + 0.7152 * srgb_to_linear(c.g) + 0.0722 * srgb_to_linear(c.b)
}

fn contrast_ratio(a: Color, b: Color) -> f32 {
    let la = wcag_luminance(a);
    let lb = wcag_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

fn on_color_for(bg: Color) -> Color {
    let dark = rgb(0x000000);
    let light = rgb(0xffffff);
    if contrast_ratio(bg, dark) >= contrast_ratio(bg, light) {
        dark
    } else {
        light
    }
}

fn mix_color(base: Color, tint: Color, t: f32, alpha: f32) -> Color {
    let f = t.clamp(0.0, 1.0);
    Color {
        r: (base.r * (1.0 - f) + tint.r * f).clamp(0.0, 1.0),
        g: (base.g * (1.0 - f) + tint.g * f).clamp(0.0, 1.0),
        b: (base.b * (1.0 - f) + tint.b * f).clamp(0.0, 1.0),
        a: alpha.clamp(0.0, 1.0),
    }
}

fn clamped_ambient_dom(dominant: [u8; 3], is_light: bool) -> Color {
    let mut dom = Color::from_rgb8(dominant[0], dominant[1], dominant[2]);
    let lum = relative_luminance(dom);
    if is_light {
        if lum < 0.40 {
            let amt = ((0.40 - lum) / 0.60).clamp(0.0, 1.0);
            dom = lighten(dom, amt);
        }
    } else if lum > 0.35 {
        let scale = 0.35 / lum;
        dom = Color {
            r: (dom.r * scale).clamp(0.0, 1.0),
            g: (dom.g * scale).clamp(0.0, 1.0),
            b: (dom.b * scale).clamp(0.0, 1.0),
            a: 1.0,
        };
    }
    dom
}

pub fn preview_palette(mode: ThemeMode) -> ThemePalette {
    base_palette(mode)
}

pub fn palette(mode: ThemeMode) -> ThemePalette {
    if !HAS_PALETTE_OVERRIDE.load(Ordering::Acquire) {
        return base_palette(mode);
    }
    if let Ok(cache) = override_palette_cache_cell().read()
        && let Some((cached_mode, cached_pal)) = *cache
        && cached_mode == mode
    {
        return cached_pal;
    }
    let mut p = base_palette(mode);
    if let Some(ov) = active_palette_override() {
        if let Some(c) = ov.bg_base {
            p.bg_base = c;
            p.is_light = relative_luminance(c) > 0.55;
            if p.is_light {
                p.bg_dock = lighten(c, 0.04);
                p.bg_top_tint = darken(c, 0.04);
                p.play_cta_bg = rgb(0x18181b);
                p.play_cta_fg = rgb(0xffffff);
                p.hover_rgb = (0.0, 0.0, 0.0);
                p.border_subtle = Color { r: 0.0, g: 0.0, b: 0.0, a: 0.12 };
                p.border_strong = Color { r: 0.0, g: 0.0, b: 0.0, a: 0.22 };
            } else {
                p.bg_dock = darken(c, 0.12);
                p.bg_top_tint = lighten(c, 0.08);
                p.play_cta_bg = rgb(0xffffff);
                p.play_cta_fg = c;
                p.hover_rgb = (1.0, 1.0, 1.0);
                p.border_subtle = Color { r: 1.0, g: 1.0, b: 1.0, a: 0.07 };
                p.border_strong = Color { r: 1.0, g: 1.0, b: 1.0, a: 0.14 };
            }
        }
        if let Some(c) = ov.bg_island {
            p.bg_island = c;
        }
        if let Some(c) = ov.bg_surface {
            p.bg_surface = c;
        }
        if let Some(c) = ov.bg_elevated {
            p.bg_elevated = c;
        }
        if let Some(c) = ov.text_primary {
            p.text_primary = c;
        }
        if let Some(c) = ov.text_muted {
            p.text_muted = c;
        }
        if let Some(c) = ov.accent {
            p.accent = c;
            p.on_accent = if relative_luminance(c) > 0.55 {
                rgb(0x111111)
            } else {
                rgb(0xffffff)
            };
        }
        if let Ok(mut cache) = override_palette_cache_cell().write() {
            *cache = Some((mode, p));
        }
    }
    p
}

const fn base_palette(mode: ThemeMode) -> ThemePalette {
    match mode {
        ThemeMode::TrueShuffleDark => ThemePalette {
            is_light: false,
            is_glass: false,
            bg_base: rgb(0x08080a),
            bg_top_tint: rgb(0x251914),
            bg_island: rgb(0x121216),
            bg_surface: rgb(0x0f0f13),
            bg_elevated: rgb(0x1e1e24),
            bg_dock: rgb(0x070709),
            border_subtle: Color { r: 1.0, g: 1.0, b: 1.0, a: 0.07 },
            border_strong: Color { r: 1.0, g: 1.0, b: 1.0, a: 0.14 },
            text_primary: rgb(0xf5f5f5),
            text_muted: rgb(0x9898a4),
            accent: rgb(0xff5500),
            on_accent: rgb(0xffffff),
            play_cta_bg: rgb(0xffffff),
            play_cta_fg: rgb(0x08080a),
            success: rgb(0x6ee7b7),
            warning: rgb(0xfbbf24),
            danger: rgb(0xf87171),
            hover_rgb: (1.0, 1.0, 1.0),
            likes_grad: (rgb(0x4b2b1a), rgb(0x181312)),
        },
        ThemeMode::LiquidGlass => ThemePalette {
            is_light: false,
            is_glass: true,
            bg_base: rgb(0x060b17),
            bg_top_tint: rgb(0x17345e),
            bg_island: rgb(0x0e1729),
            bg_surface: rgb(0x121d33),
            bg_elevated: rgb(0x1b2a47),
            bg_dock: rgb(0x0a1120),
            border_subtle: Color { r: 0.80, g: 0.90, b: 1.0, a: 0.16 },
            border_strong: Color { r: 0.84, g: 0.94, b: 1.0, a: 0.28 },
            text_primary: rgb(0xf0f6ff),
            text_muted: rgb(0xa4bbd8),
            accent: rgb(0x5cc8ff),
            on_accent: rgb(0x06101c),
            play_cta_bg: rgb(0xf0f6ff),
            play_cta_fg: rgb(0x060b17),
            success: rgb(0x6ee7b7),
            warning: rgb(0xfcd34d),
            danger: rgb(0xf87171),
            hover_rgb: (0.82, 0.91, 1.0),
            likes_grad: (rgb(0x285694), rgb(0x0f1c36)),
        },
        ThemeMode::AppleMusic => ThemePalette {
            is_light: false,
            is_glass: false,
            bg_base: rgb(0x111113),
            bg_top_tint: rgb(0x35141c),
            bg_island: rgb(0x1c1c1e),
            bg_surface: rgb(0x161618),
            bg_elevated: rgb(0x2c2c2e),
            bg_dock: rgb(0x141416),
            border_subtle: Color { r: 1.0, g: 1.0, b: 1.0, a: 0.08 },
            border_strong: Color { r: 1.0, g: 1.0, b: 1.0, a: 0.16 },
            text_primary: rgb(0xf5f5f7),
            text_muted: rgb(0xa1a1aa),
            accent: rgb(0xfa243c),
            on_accent: rgb(0xffffff),
            play_cta_bg: rgb(0xfa243c),
            play_cta_fg: rgb(0xffffff),
            success: rgb(0x34d399),
            warning: rgb(0xfbbf24),
            danger: rgb(0xff6b6b),
            hover_rgb: (1.0, 1.0, 1.0),
            likes_grad: (rgb(0x9e1830), rgb(0x2c1118)),
        },
        ThemeMode::SpotifyDark => ThemePalette {
            is_light: false,
            is_glass: false,
            bg_base: rgb(0x000000),
            bg_top_tint: rgb(0x153321),
            bg_island: rgb(0x121212),
            bg_surface: rgb(0x121212),
            bg_elevated: rgb(0x282828),
            bg_dock: rgb(0x000000),
            border_subtle: Color { r: 1.0, g: 1.0, b: 1.0, a: 0.07 },
            border_strong: Color { r: 1.0, g: 1.0, b: 1.0, a: 0.14 },
            text_primary: rgb(0xffffff),
            text_muted: rgb(0xb3b3b3),
            accent: rgb(0x1ed760),
            on_accent: rgb(0x000000),
            play_cta_bg: rgb(0x1ed760),
            play_cta_fg: rgb(0x000000),
            success: rgb(0x1ed760),
            warning: rgb(0xf59e0b),
            danger: rgb(0xf87171),
            hover_rgb: (1.0, 1.0, 1.0),
            likes_grad: (rgb(0x450af5), rgb(0x7e7ce0)),
        },
        ThemeMode::SoundCloudOrange => ThemePalette {
            is_light: false,
            is_glass: false,
            bg_base: rgb(0x100c0a),
            bg_top_tint: rgb(0x28130a),
            bg_island: rgb(0x15110f),
            bg_surface: rgb(0x191412),
            bg_elevated: rgb(0x241d19),
            bg_dock: rgb(0x120e0c),
            border_subtle: Color { r: 1.0, g: 1.0, b: 1.0, a: 0.07 },
            border_strong: Color { r: 1.0, g: 1.0, b: 1.0, a: 0.15 },
            text_primary: rgb(0xf5f1ee),
            text_muted: rgb(0xa89990),
            accent: rgb(0xff5500),
            on_accent: rgb(0xffffff),
            play_cta_bg: rgb(0xffffff),
            play_cta_fg: rgb(0x100c0a),
            success: rgb(0x6ee7b7),
            warning: rgb(0xfbbf24),
            danger: rgb(0xf87171),
            hover_rgb: (1.0, 1.0, 1.0),
            likes_grad: (rgb(0x9a3406), rgb(0x2b1208)),
        },
        ThemeMode::CatppuccinMocha => ThemePalette {
            is_light: false,
            is_glass: false,
            bg_base: rgb(0x11111b),
            bg_top_tint: rgb(0x1e1e2e),
            bg_island: rgb(0x181825),
            bg_surface: rgb(0x1e1e2e),
            bg_elevated: rgb(0x313244),
            bg_dock: rgb(0x14141f),
            border_subtle: Color { r: 0.80, g: 0.84, b: 0.96, a: 0.08 },
            border_strong: Color { r: 0.80, g: 0.84, b: 0.96, a: 0.16 },
            text_primary: rgb(0xcdd6f4),
            text_muted: rgb(0xa6adc8),
            accent: rgb(0xcba6f7),
            on_accent: rgb(0x11111b),
            play_cta_bg: rgb(0xffffff),
            play_cta_fg: rgb(0x11111b),
            success: rgb(0xa6e3a1),
            warning: rgb(0xf9e2af),
            danger: rgb(0xf38ba8),
            hover_rgb: (1.0, 1.0, 1.0),
            likes_grad: (rgb(0x58427c), rgb(0x262138)),
        },
        ThemeMode::CatppuccinMacchiato => ThemePalette {
            is_light: false,
            is_glass: false,
            bg_base: rgb(0x181926),
            bg_top_tint: rgb(0x24273a),
            bg_island: rgb(0x1e2030),
            bg_surface: rgb(0x24273a),
            bg_elevated: rgb(0x363a4f),
            bg_dock: rgb(0x1a1c2a),
            border_subtle: Color { r: 0.79, g: 0.83, b: 0.96, a: 0.08 },
            border_strong: Color { r: 0.79, g: 0.83, b: 0.96, a: 0.16 },
            text_primary: rgb(0xcad3f5),
            text_muted: rgb(0xa5adcb),
            accent: rgb(0xc6a0f6),
            on_accent: rgb(0x181926),
            play_cta_bg: rgb(0xffffff),
            play_cta_fg: rgb(0x181926),
            success: rgb(0xa6da95),
            warning: rgb(0xeed49f),
            danger: rgb(0xed8796),
            hover_rgb: (1.0, 1.0, 1.0),
            likes_grad: (rgb(0x5b467f), rgb(0x29263c)),
        },
        ThemeMode::CatppuccinLatte => ThemePalette {
            is_light: true,
            is_glass: false,
            bg_base: rgb(0xe6eaf0),
            bg_top_tint: rgb(0xe9e2fa),
            bg_island: rgb(0xffffff),
            bg_surface: rgb(0xf4f6fa),
            bg_elevated: rgb(0xffffff),
            bg_dock: rgb(0xf8fafc),
            border_subtle: Color {
                r: 0.06,
                g: 0.09,
                b: 0.16,
                a: 0.09,
            },
            border_strong: Color {
                r: 0.06,
                g: 0.09,
                b: 0.16,
                a: 0.18,
            },
            text_primary: rgb(0x181b2c),
            text_muted: rgb(0x525870),
            accent: rgb(0x7c2ae8),
            on_accent: rgb(0xffffff),
            play_cta_bg: rgb(0x18181b),
            play_cta_fg: rgb(0xffffff),
            success: rgb(0x2d7a1e),
            warning: rgb(0x9a5d04),
            danger: rgb(0xb80e32),
            hover_rgb: (0.0, 0.0, 0.0),
            likes_grad: (rgb(0x8839ef), rgb(0x5e2ca5)),
        },
        ThemeMode::TokyoNight => ThemePalette {
            is_light: false,
            is_glass: false,
            bg_base: rgb(0x16161e),
            bg_top_tint: rgb(0x22253a),
            bg_island: rgb(0x1a1b26),
            bg_surface: rgb(0x24283b),
            bg_elevated: rgb(0x2f3549),
            bg_dock: rgb(0x14151e),
            border_subtle: Color { r: 0.75, g: 0.79, b: 0.96, a: 0.08 },
            border_strong: Color { r: 0.75, g: 0.79, b: 0.96, a: 0.16 },
            text_primary: rgb(0xc0caf5),
            text_muted: rgb(0x8f95b5),
            accent: rgb(0x7aa2f7),
            on_accent: rgb(0x16161e),
            play_cta_bg: rgb(0xffffff),
            play_cta_fg: rgb(0x16161e),
            success: rgb(0x9ece6a),
            warning: rgb(0xe0af68),
            danger: rgb(0xf7768e),
            hover_rgb: (1.0, 1.0, 1.0),
            likes_grad: (rgb(0x3d59a1), rgb(0x1f2641)),
        },
        ThemeMode::Dracula => ThemePalette {
            is_light: false,
            is_glass: false,
            bg_base: rgb(0x1d1e28),
            bg_top_tint: rgb(0x2e2640),
            bg_island: rgb(0x282a36),
            bg_surface: rgb(0x313444),
            bg_elevated: rgb(0x44475a),
            bg_dock: rgb(0x1e1f2b),
            border_subtle: Color { r: 0.97, g: 0.97, b: 0.95, a: 0.08 },
            border_strong: Color { r: 0.97, g: 0.97, b: 0.95, a: 0.16 },
            text_primary: rgb(0xf8f8f2),
            text_muted: rgb(0x929fc9),
            accent: rgb(0xbd93f9),
            on_accent: rgb(0x1d1e28),
            play_cta_bg: rgb(0xffffff),
            play_cta_fg: rgb(0x1d1e28),
            success: rgb(0x50fa7b),
            warning: rgb(0xf1fa8c),
            danger: rgb(0xff5555),
            hover_rgb: (1.0, 1.0, 1.0),
            likes_grad: (rgb(0x62479b), rgb(0x2d2444)),
        },
        ThemeMode::Nord => ThemePalette {
            is_light: false,
            is_glass: false,
            bg_base: rgb(0x242933),
            bg_top_tint: rgb(0x2e3746),
            bg_island: rgb(0x2e3440),
            bg_surface: rgb(0x3b4252),
            bg_elevated: rgb(0x434c5e),
            bg_dock: rgb(0x222730),
            border_subtle: Color { r: 0.93, g: 0.94, b: 0.96, a: 0.08 },
            border_strong: Color { r: 0.93, g: 0.94, b: 0.96, a: 0.16 },
            text_primary: rgb(0xeceff4),
            text_muted: rgb(0x9aa7bd),
            accent: rgb(0x88c0d0),
            on_accent: rgb(0x242933),
            play_cta_bg: rgb(0xffffff),
            play_cta_fg: rgb(0x242933),
            success: rgb(0xa3be8c),
            warning: rgb(0xebcb8b),
            danger: rgb(0xbf616a),
            hover_rgb: (1.0, 1.0, 1.0),
            likes_grad: (rgb(0x4c6f89), rgb(0x2f3b4a)),
        },
        ThemeMode::GruvboxDark => ThemePalette {
            is_light: false,
            is_glass: false,
            bg_base: rgb(0x1d2021),
            bg_top_tint: rgb(0x322922),
            bg_island: rgb(0x282828),
            bg_surface: rgb(0x32302f),
            bg_elevated: rgb(0x3c3836),
            bg_dock: rgb(0x1b1d1e),
            border_subtle: Color { r: 0.92, g: 0.86, b: 0.70, a: 0.09 },
            border_strong: Color { r: 0.92, g: 0.86, b: 0.70, a: 0.18 },
            text_primary: rgb(0xebdbb2),
            text_muted: rgb(0xa89984),
            accent: rgb(0xfe8019),
            on_accent: rgb(0x1d2021),
            play_cta_bg: rgb(0xffffff),
            play_cta_fg: rgb(0x1d2021),
            success: rgb(0xb8bb26),
            warning: rgb(0xfabd2f),
            danger: rgb(0xfb4934),
            hover_rgb: (1.0, 1.0, 1.0),
            likes_grad: (rgb(0x9c4d14), rgb(0x3b2618)),
        },
        ThemeMode::RosePine => ThemePalette {
            is_light: false,
            is_glass: false,
            bg_base: rgb(0x191724),
            bg_top_tint: rgb(0x2b2438),
            bg_island: rgb(0x1f1d2e),
            bg_surface: rgb(0x26233a),
            bg_elevated: rgb(0x393552),
            bg_dock: rgb(0x171520),
            border_subtle: Color { r: 0.88, g: 0.87, b: 0.96, a: 0.08 },
            border_strong: Color { r: 0.88, g: 0.87, b: 0.96, a: 0.16 },
            text_primary: rgb(0xe0def4),
            text_muted: rgb(0x9e9ab8),
            accent: rgb(0xebbcba),
            on_accent: rgb(0x191724),
            play_cta_bg: rgb(0xffffff),
            play_cta_fg: rgb(0x191724),
            success: rgb(0x9ccfd8),
            warning: rgb(0xf6c177),
            danger: rgb(0xeb6f92),
            hover_rgb: (1.0, 1.0, 1.0),
            likes_grad: (rgb(0x6e475d), rgb(0x2e2336)),
        },
    }
}

fn color_approx_eq(a: Color, b: Color) -> bool {
    (a.r - b.r).abs() < 0.002 && (a.g - b.g).abs() < 0.002 && (a.b - b.b).abs() < 0.002
}

fn mode_from_theme_name(name: &str) -> Option<ThemeMode> {
    match name {
        "Obsidian" => Some(ThemeMode::TrueShuffleDark),
        "Liquid Glass" => Some(ThemeMode::LiquidGlass),
        "Apple Music" => Some(ThemeMode::AppleMusic),
        "Spotify" => Some(ThemeMode::SpotifyDark),
        "SoundCloud" => Some(ThemeMode::SoundCloudOrange),
        "Catppuccin Mocha" => Some(ThemeMode::CatppuccinMocha),
        "Catppuccin Macchiato" => Some(ThemeMode::CatppuccinMacchiato),
        "Catppuccin Latte" => Some(ThemeMode::CatppuccinLatte),
        "Tokyo Night" => Some(ThemeMode::TokyoNight),
        "Dracula" => Some(ThemeMode::Dracula),
        "Nord" => Some(ThemeMode::Nord),
        "Gruvbox Dark" => Some(ThemeMode::GruvboxDark),
        "Rosé Pine" => Some(ThemeMode::RosePine),
        _ => None,
    }
}

pub fn palette_of(theme: &Theme) -> ThemePalette {
    if let Some(mode) = mode_from_theme_name(theme.name()) {
        return palette(mode);
    }
    let tp = theme.palette();
    for &mode in ThemeMode::all() {
        let cand = palette(mode);
        if color_approx_eq(tp.background, cand.bg_base)
            && color_approx_eq(tp.primary, cand.accent)
        {
            return cand;
        }
    }
    palette(ThemeMode::TrueShuffleDark)
}

fn lighten(c: Color, amt: f32) -> Color {
    Color {
        r: (c.r + (1.0 - c.r) * amt).clamp(0.0, 1.0),
        g: (c.g + (1.0 - c.g) * amt).clamp(0.0, 1.0),
        b: (c.b + (1.0 - c.b) * amt).clamp(0.0, 1.0),
        a: c.a,
    }
}

fn darken(c: Color, amt: f32) -> Color {
    Color {
        r: (c.r * (1.0 - amt)).clamp(0.0, 1.0),
        g: (c.g * (1.0 - amt)).clamp(0.0, 1.0),
        b: (c.b * (1.0 - amt)).clamp(0.0, 1.0),
        a: c.a,
    }
}

pub fn accent_color(mode: ThemeMode) -> Color {
    palette(mode).accent
}

pub fn build_theme(mode: ThemeMode) -> Theme {
    let p = palette(mode);
    Theme::custom(
        mode.display_name().to_string(),
        Palette {
            background: p.bg_base,
            text: p.text_primary,
            primary: p.accent,
            success: p.success,
            warning: p.warning,
            danger: p.danger,
        },
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeLayout {
    StudioMatte,
    LiquidGlass,
    AppleMusic,
    Spotify,
}

pub const fn theme_layout(mode: ThemeMode) -> ThemeLayout {
    match mode {
        ThemeMode::LiquidGlass => ThemeLayout::LiquidGlass,
        ThemeMode::AppleMusic => ThemeLayout::AppleMusic,
        ThemeMode::SpotifyDark => ThemeLayout::Spotify,
        _ => ThemeLayout::StudioMatte,
    }
}

pub fn layout_of(theme: &Theme) -> ThemeLayout {
    if let Some(mode) = mode_from_theme_name(theme.name()) {
        return theme_layout(mode);
    }
    ThemeLayout::StudioMatte
}

/// Flush neutral Studio Matte shell window (or whisper-thin glass veil over real Win11 DWM Acrylic).
pub fn obsidian_shell_window(mode: ThemeMode, is_maximized: bool) -> container::Style {
    let p = palette(mode);
    let (background, border_color) = if theme_layout(mode) == ThemeLayout::LiquidGlass {
        (
            Background::Color(Color { r: 0.04, g: 0.07, b: 0.14, a: 0.16 }),
            Color { r: 0.86, g: 0.94, b: 1.0, a: 0.24 },
        )
    } else {
        (p.bg_base.into(), p.border_strong)
    };
    container::Style {
        background: Some(background),
        border: Border {
            color: border_color,
            width: if is_maximized { 0.0 } else { 1.0 },
            radius: 0.0.into(),
        },
        text_color: Some(p.text_primary),
        ..Default::default()
    }
}

pub fn titlebar_surface(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    let bg = match layout_of(theme) {
        ThemeLayout::LiquidGlass => Color::TRANSPARENT,
        ThemeLayout::Spotify => p.bg_base,
        ThemeLayout::AppleMusic | ThemeLayout::StudioMatte => p.bg_base,
    };
    container::Style {
        background: Some(bg.into()),
        text_color: Some(p.text_primary),
        ..Default::default()
    }
}

pub fn sidebar_surface(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    match layout_of(theme) {
        ThemeLayout::LiquidGlass => container::Style {
            background: Some(Color { r: 0.06, g: 0.10, b: 0.18, a: 0.46 }.into()),
            border: Border {
                color: Color { r: 0.86, g: 0.94, b: 1.0, a: 0.22 },
                width: 1.0,
                radius: 16.0.into(),
            },
            text_color: Some(p.text_primary),
            ..Default::default()
        },
        ThemeLayout::Spotify => container::Style {
            background: Some(p.bg_island.into()),
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 10.0.into(),
            },
            text_color: Some(p.text_primary),
            ..Default::default()
        },
        ThemeLayout::StudioMatte => container::Style {
            background: Some(p.bg_surface.into()),
            border: Border {
                color: p.border_subtle,
                width: 1.0,
                radius: 10.0.into(),
            },
            shadow: if p.is_light {
                Shadow {
                    color: Color::from_rgba(0.06, 0.09, 0.16, 0.06),
                    offset: iced::Vector::new(0.0, 2.0),
                    blur_radius: 10.0,
                }
            } else {
                Shadow::default()
            },
            text_color: Some(p.text_primary),
            ..Default::default()
        },
        ThemeLayout::AppleMusic => container::Style {
            background: Some(p.bg_surface.into()),
            text_color: Some(p.text_primary),
            ..Default::default()
        },
    }
}

pub fn main_stage_surface(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    match layout_of(theme) {
        ThemeLayout::LiquidGlass => container::Style {
            background: Some(Color { r: 0.05, g: 0.09, b: 0.16, a: 0.42 }.into()),
            border: Border {
                color: Color { r: 0.86, g: 0.94, b: 1.0, a: 0.22 },
                width: 1.0,
                radius: 16.0.into(),
            },
            text_color: Some(p.text_primary),
            ..Default::default()
        },
        ThemeLayout::Spotify => container::Style {
            background: Some(p.bg_island.into()),
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 10.0.into(),
            },
            text_color: Some(p.text_primary),
            ..Default::default()
        },
        ThemeLayout::StudioMatte => container::Style {
            background: Some(p.bg_island.into()),
            border: Border {
                color: p.border_subtle,
                width: 1.0,
                radius: 10.0.into(),
            },
            shadow: if p.is_light {
                Shadow {
                    color: Color::from_rgba(0.06, 0.09, 0.16, 0.06),
                    offset: iced::Vector::new(0.0, 2.0),
                    blur_radius: 10.0,
                }
            } else {
                Shadow::default()
            },
            text_color: Some(p.text_primary),
            ..Default::default()
        },
        ThemeLayout::AppleMusic => container::Style {
            background: Some(p.bg_island.into()),
            text_color: Some(p.text_primary),
            ..Default::default()
        },
    }
}

pub fn main_hero_wash_blended(
    mode: ThemeMode,
    dominant: Option<[u8; 3]>,
    blend: f32,
) -> container::Style {
    let p = palette(mode);
    let b = blend.clamp(0.0, 1.0);
    let grad = if let Some(dom_rgb) = dominant
        && b > 0.005
    {
        let dom = clamped_ambient_dom(dom_rgb, p.is_light);
        if theme_layout(mode) == ThemeLayout::LiquidGlass {
            let base_top = Color { r: 0.36, g: 0.62, b: 0.92, a: 0.20 };
            let target_top = Color { a: 0.24, ..dom };
            let top = mix_color(base_top, target_top, b, base_top.a + (target_top.a - base_top.a) * b);
            Linear::new(Radians(std::f32::consts::PI))
                .add_stop(0.0, top)
                .add_stop(0.52, Color { a: 0.0, ..dom })
                .add_stop(1.0, Color { a: 0.0, ..dom })
        } else if p.is_light {
            let top_tint = mix_color(p.bg_top_tint, dom, 0.22 * b, 1.0);
            Linear::new(Radians(std::f32::consts::PI))
                .add_stop(0.0, top_tint)
                .add_stop(0.44, p.bg_island)
                .add_stop(1.0, p.bg_island)
        } else {
            let top_tint = mix_color(p.bg_top_tint, dom, 0.36 * b, 1.0);
            let mid_tint = mix_color(p.bg_island, dom, 0.12 * b, 1.0);
            Linear::new(Radians(std::f32::consts::PI))
                .add_stop(0.0, top_tint)
                .add_stop(0.22, mid_tint)
                .add_stop(0.48, p.bg_island)
                .add_stop(1.0, p.bg_island)
        }
    } else if theme_layout(mode) == ThemeLayout::LiquidGlass {
        Linear::new(Radians(std::f32::consts::PI))
            .add_stop(0.0, Color { r: 0.36, g: 0.62, b: 0.92, a: 0.20 })
            .add_stop(0.48, Color { r: 0.05, g: 0.09, b: 0.16, a: 0.0 })
            .add_stop(1.0, Color { r: 0.05, g: 0.09, b: 0.16, a: 0.0 })
    } else {
        Linear::new(Radians(std::f32::consts::PI))
            .add_stop(0.0, p.bg_top_tint)
            .add_stop(0.38, p.bg_island)
            .add_stop(1.0, p.bg_island)
    };
    container::Style {
        background: Some(Background::Gradient(Gradient::Linear(grad))),
        text_color: Some(p.text_primary),
        ..Default::default()
    }
}

pub fn hero_cover_frame(mode: ThemeMode) -> container::Style {
    let p = palette(mode);
    let radius = match theme_layout(mode) {
        ThemeLayout::AppleMusic => 10.0,
        ThemeLayout::LiquidGlass => 12.0,
        ThemeLayout::Spotify | ThemeLayout::StudioMatte => 8.0,
    };
    container::Style {
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: radius.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, if p.is_light { 0.16 } else { 0.48 }),
            offset: iced::Vector::new(0.0, 10.0),
            blur_radius: 28.0,
        },
        ..Default::default()
    }
}

pub fn queue_rail_surface(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    match layout_of(theme) {
        ThemeLayout::LiquidGlass => container::Style {
            background: Some(Color { r: 0.06, g: 0.10, b: 0.18, a: 0.46 }.into()),
            border: Border {
                color: Color { r: 0.86, g: 0.94, b: 1.0, a: 0.22 },
                width: 1.0,
                radius: 16.0.into(),
            },
            text_color: Some(p.text_primary),
            ..Default::default()
        },
        ThemeLayout::Spotify => container::Style {
            background: Some(p.bg_island.into()),
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 10.0.into(),
            },
            text_color: Some(p.text_primary),
            ..Default::default()
        },
        ThemeLayout::StudioMatte => container::Style {
            background: Some(p.bg_surface.into()),
            border: Border {
                color: p.border_subtle,
                width: 1.0,
                radius: 10.0.into(),
            },
            shadow: if p.is_light {
                Shadow {
                    color: Color::from_rgba(0.06, 0.09, 0.16, 0.06),
                    offset: iced::Vector::new(0.0, 2.0),
                    blur_radius: 10.0,
                }
            } else {
                Shadow::default()
            },
            text_color: Some(p.text_primary),
            ..Default::default()
        },
        ThemeLayout::AppleMusic => container::Style {
            background: Some(p.bg_surface.into()),
            text_color: Some(p.text_primary),
            ..Default::default()
        },
    }
}

pub fn floating_dock(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    match layout_of(theme) {
        ThemeLayout::LiquidGlass => container::Style {
            background: Some(Color { r: 0.07, g: 0.11, b: 0.20, a: 0.58 }.into()),
            border: Border {
                color: Color { r: 0.88, g: 0.95, b: 1.0, a: 0.28 },
                width: 1.0,
                radius: 20.0.into(),
            },
            shadow: Shadow {
                color: Color::from_rgba(0.0, 0.0, 0.0, 0.36),
                offset: iced::Vector::new(0.0, 6.0),
                blur_radius: 20.0,
            },
            text_color: Some(p.text_primary),
            ..Default::default()
        },
        ThemeLayout::Spotify => container::Style {
            background: Some(p.bg_dock.into()),
            shadow: Shadow::default(),
            text_color: Some(p.text_primary),
            ..Default::default()
        },
        ThemeLayout::AppleMusic | ThemeLayout::StudioMatte => container::Style {
            background: Some(p.bg_dock.into()),
            shadow: Shadow::default(),
            text_color: Some(p.text_primary),
            ..Default::default()
        },
    }
}

pub fn apple_music_topbar_surface(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    container::Style {
        background: Some(p.bg_island.into()),
        text_color: Some(p.text_primary),
        ..Default::default()
    }
}

pub fn apple_music_lcd_pill(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    container::Style {
        background: Some(rgb(0x26262a).into()),
        border: Border {
            color: Color { r: 1.0, g: 1.0, b: 1.0, a: 0.10 },
            width: 1.0,
            radius: 10.0.into(),
        },
        text_color: Some(p.text_primary),
        ..Default::default()
    }
}

pub fn btn_apple_play_pill(theme: &Theme, status: button::Status) -> button::Style {
    let p = palette_of(theme);
    let bg = match status {
        button::Status::Hovered => lighten(p.accent, 0.10),
        button::Status::Pressed => darken(p.accent, 0.12),
        button::Status::Disabled => p.bg_elevated,
        button::Status::Active => p.accent,
    };
    button::Style {
        background: Some(bg.into()),
        text_color: if matches!(status, button::Status::Disabled) {
            p.text_muted
        } else {
            p.on_accent
        },
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 8.0.into(),
        },
        ..Default::default()
    }
}

pub fn btn_apple_shuffle_pill(theme: &Theme, status: button::Status) -> button::Style {
    let p = palette_of(theme);
    let bg = match status {
        button::Status::Hovered => lighten(p.bg_elevated, 0.08),
        button::Status::Pressed => darken(p.bg_elevated, 0.06),
        _ => p.bg_elevated,
    };
    button::Style {
        background: Some(bg.into()),
        text_color: p.accent,
        border: Border {
            color: p.border_subtle,
            width: 1.0,
            radius: 8.0.into(),
        },
        ..Default::default()
    }
}

pub fn mini_window_surface(mode: ThemeMode) -> container::Style {
    let p = palette(mode);
    let (bg, border_color, radius) = if theme_layout(mode) == ThemeLayout::LiquidGlass {
        (
            Color { r: 0.06, g: 0.10, b: 0.18, a: 0.62 },
            Color { r: 0.88, g: 0.95, b: 1.0, a: 0.28 },
            14.0,
        )
    } else {
        (p.bg_dock, p.border_strong, 8.0)
    };
    container::Style {
        background: Some(bg.into()),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: radius.into(),
        },
        text_color: Some(p.text_primary),
        ..Default::default()
    }
}

pub fn likes_cover_art(mode: ThemeMode) -> container::Style {
    let p = palette(mode);
    let (c1, c2) = p.likes_grad;
    let radius = match theme_layout(mode) {
        ThemeLayout::AppleMusic => 10.0,
        ThemeLayout::LiquidGlass => 12.0,
        ThemeLayout::Spotify => 6.0,
        ThemeLayout::StudioMatte => 4.0,
    };
    let grad = Linear::new(Radians(std::f32::consts::PI * 0.75))
        .add_stop(0.0, c1)
        .add_stop(1.0, c2);
    container::Style {
        background: Some(Background::Gradient(Gradient::Linear(grad))),
        border: Border {
            color: p.border_subtle,
            width: 1.0,
            radius: radius.into(),
        },
        text_color: Some(p.text_primary),
        ..Default::default()
    }
}

pub fn btn_home_circle(theme: &Theme, active: bool, status: button::Status) -> button::Style {
    let p = palette_of(theme);
    let base_bg = match layout_of(theme) {
        ThemeLayout::LiquidGlass => Color {
            r: 0.82,
            g: 0.92,
            b: 1.0,
            a: 0.11,
        },
        ThemeLayout::Spotify => rgb(0x1f1f1f),
        ThemeLayout::AppleMusic => p.overlay(0.08),
        ThemeLayout::StudioMatte => p.overlay(0.06),
    };
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => p.overlay(0.14),
        _ if active => mix_color(base_bg, p.accent, 0.14, base_bg.a.max(0.16)),
        _ => base_bg,
    };
    let border_color = if active {
        Color { a: 0.45, ..p.accent }
    } else if layout_of(theme) == ThemeLayout::LiquidGlass {
        Color {
            r: 0.88,
            g: 0.95,
            b: 1.0,
            a: 0.22,
        }
    } else {
        p.border_subtle
    };
    button::Style {
        background: Some(bg.into()),
        text_color: if active { p.accent } else { p.text_primary },
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 999.0.into(),
        },
        ..Default::default()
    }
}

pub fn btn_nav_history(theme: &Theme, enabled: bool, status: button::Status) -> button::Style {
    let p = palette_of(theme);
    let bg = match (enabled, status) {
        (true, button::Status::Hovered | button::Status::Pressed) => Some(p.overlay(0.08).into()),
        _ => None,
    };
    let text_color = if enabled {
        p.text_primary
    } else {
        Color {
            a: 0.32,
            ..p.text_muted
        }
    };
    button::Style {
        background: bg,
        text_color,
        border: Border {
            radius: 999.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

#[inline]
pub fn with_alpha(c: Color, alpha: f32) -> Color {
    Color {
        a: c.a * alpha.clamp(0.0, 1.0),
        ..c
    }
}

pub fn popover_backdrop_alpha(alpha: f32, max_dim: f32) -> container::Style {
    let a = alpha.clamp(0.0, 1.0);
    container::Style {
        background: Some(Color::from_rgba(0.0, 0.0, 0.0, max_dim.clamp(0.0, 1.0) * a).into()),
        ..Default::default()
    }
}

pub fn hairline_divider(theme: &Theme) -> container::Style {
    hairline_divider_alpha(theme, 1.0)
}

pub fn hairline_divider_alpha(theme: &Theme, alpha: f32) -> container::Style {
    let p = palette_of(theme);
    container::Style {
        background: Some(with_alpha(p.overlay(0.08), alpha).into()),
        ..Default::default()
    }
}

pub fn panel_main(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    container::Style {
        background: Some(Color::TRANSPARENT.into()),
        text_color: Some(p.text_primary),
        ..Default::default()
    }
}

pub fn btn_play_primary(theme: &Theme, status: button::Status) -> button::Style {
    let p = palette_of(theme);
    let (bg, shadow_alpha) = match status {
        button::Status::Hovered => (
            if p.is_light {
                lighten(p.play_cta_bg, 0.14)
            } else {
                lighten(p.play_cta_bg, 0.08)
            },
            if p.is_light { 0.22 } else { 0.36 },
        ),
        button::Status::Pressed => (
            if p.is_light {
                lighten(p.play_cta_bg, 0.22)
            } else {
                darken(p.play_cta_bg, 0.14)
            },
            if p.is_light { 0.12 } else { 0.20 },
        ),
        button::Status::Disabled => (p.bg_elevated, 0.0),
        button::Status::Active => (p.play_cta_bg, if p.is_light { 0.14 } else { 0.26 }),
    };
    button::Style {
        background: Some(bg.into()),
        text_color: if matches!(status, button::Status::Disabled) {
            p.text_muted
        } else {
            p.play_cta_fg
        },
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 999.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, shadow_alpha),
            offset: iced::Vector::new(0.0, 4.0),
            blur_radius: 16.0,
        },
        ..Default::default()
    }
}

pub fn btn_accent(theme: &Theme, status: button::Status) -> button::Style {
    let p = palette_of(theme);
    let (base_bg, border_color, border_w) = match status {
        button::Status::Hovered => (
            if p.is_light { darken(p.accent, 0.08) } else { lighten(p.accent, 0.14) },
            p.overlay(0.22),
            1.0,
        ),
        button::Status::Pressed => (darken(p.accent, 0.14), Color::TRANSPARENT, 0.0),
        button::Status::Disabled => (p.bg_elevated, Color::TRANSPARENT, 0.0),
        button::Status::Active => (p.accent, Color::TRANSPARENT, 0.0),
    };
    button::Style {
        background: Some(base_bg.into()),
        text_color: if matches!(status, button::Status::Disabled) {
            p.text_muted
        } else {
            p.on_accent
        },
        border: Border {
            color: border_color,
            width: border_w,
            radius: 8.0.into(),
        },
        ..Default::default()
    }
}

pub fn btn_pill_accent(theme: &Theme, status: button::Status) -> button::Style {
    let p = palette_of(theme);
    let (base_bg, border_color, border_w) = match status {
        button::Status::Hovered => (
            if p.is_light { darken(p.accent, 0.08) } else { lighten(p.accent, 0.14) },
            p.overlay(0.22),
            1.0,
        ),
        button::Status::Pressed => (darken(p.accent, 0.14), Color::TRANSPARENT, 0.0),
        button::Status::Disabled => (p.bg_elevated, Color::TRANSPARENT, 0.0),
        button::Status::Active => (p.accent, Color::TRANSPARENT, 0.0),
    };
    button::Style {
        background: Some(base_bg.into()),
        text_color: if matches!(status, button::Status::Disabled) {
            p.text_muted
        } else {
            p.on_accent
        },
        border: Border {
            color: border_color,
            width: border_w,
            radius: 999.0.into(),
        },
        ..Default::default()
    }
}

pub fn btn_subtle(theme: &Theme, status: button::Status) -> button::Style {
    let p = palette_of(theme);
    let (bg, border_color, text_color) = if p.is_glass {
        match status {
            button::Status::Hovered => (
                Color { r: 0.74, g: 0.87, b: 1.0, a: 0.16 },
                Color { r: 0.82, g: 0.92, b: 1.0, a: 0.28 },
                p.text_primary,
            ),
            button::Status::Pressed => (
                Color { r: 0.74, g: 0.87, b: 1.0, a: 0.22 },
                Color { r: 0.82, g: 0.92, b: 1.0, a: 0.34 },
                p.text_primary,
            ),
            button::Status::Disabled => (
                Color { r: 0.74, g: 0.87, b: 1.0, a: 0.04 },
                p.border_subtle,
                Color {
                    a: 0.45,
                    ..p.text_muted
                },
            ),
            _ => (
                Color { r: 0.74, g: 0.87, b: 1.0, a: 0.09 },
                Color { r: 0.80, g: 0.91, b: 1.0, a: 0.20 },
                p.text_primary,
            ),
        }
    } else {
        match status {
            button::Status::Hovered => (p.overlay(0.11), p.border_strong, p.text_primary),
            button::Status::Pressed => (p.overlay(0.16), p.border_strong, p.text_primary),
            button::Status::Disabled => (
                p.overlay(0.025),
                p.border_subtle,
                Color {
                    a: 0.45,
                    ..p.text_muted
                },
            ),
            _ => (p.overlay(0.05), p.border_subtle, p.text_primary),
        }
    };
    button::Style {
        background: Some(bg.into()),
        text_color,
        border: Border {
            color: border_color,
            width: 1.0,
            radius: if p.is_glass { 9.0.into() } else { 8.0.into() },
        },
        ..Default::default()
    }
}

pub fn btn_subtle_pill(theme: &Theme, active: bool, status: button::Status) -> button::Style {
    let p = palette_of(theme);
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let (bg, border_color, text_color) = if active {
        (
            Color {
                a: if hovered { 0.24 } else { 0.16 },
                ..p.accent
            },
            Color {
                a: if hovered { 0.56 } else { 0.42 },
                ..p.accent
            },
            if contrast_ratio(p.bg_island, p.accent) >= 3.0 {
                p.accent
            } else {
                p.text_primary
            },
        )
    } else if p.is_glass {
        (
            Color {
                r: 0.78,
                g: 0.90,
                b: 1.0,
                a: if hovered { 0.17 } else { 0.10 },
            },
            Color {
                r: 0.86,
                g: 0.94,
                b: 1.0,
                a: if hovered { 0.28 } else { 0.18 },
            },
            p.text_primary,
        )
    } else {
        (
            p.overlay(if hovered { 0.12 } else { 0.065 }),
            if hovered {
                p.border_strong
            } else {
                p.border_subtle
            },
            p.text_primary,
        )
    };
    button::Style {
        background: Some(bg.into()),
        text_color,
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 999.0.into(),
        },
        ..Default::default()
    }
}

pub fn btn_mix_pill_alpha(
    theme: &Theme,
    active: bool,
    status: button::Status,
    alpha: f32,
) -> button::Style {
    let p = palette_of(theme);
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let pressed = matches!(status, button::Status::Pressed);
    let (bg, text_color) = if active {
        if p.is_light {
            let fill = if pressed {
                lighten(p.text_primary, 0.14)
            } else if hovered {
                lighten(p.text_primary, 0.08)
            } else {
                p.text_primary
            };
            (fill, Color::WHITE)
        } else {
            let fill = if pressed {
                rgb(0xdcdcdc)
            } else if hovered {
                rgb(0xeaeaea)
            } else {
                Color::WHITE
            };
            (fill, rgb(0x121212))
        }
    } else if p.is_light {
        let a = if pressed {
            0.17
        } else if hovered {
            0.13
        } else {
            0.07
        };
        (Color::from_rgba(0.0, 0.0, 0.0, a), p.text_primary)
    } else {
        let a = if pressed {
            0.22
        } else if hovered {
            0.17
        } else {
            0.10
        };
        (Color::from_rgba(1.0, 1.0, 1.0, a), p.text_primary)
    };
    button::Style {
        background: Some(with_alpha(bg, alpha).into()),
        text_color: with_alpha(text_color, alpha),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 999.0.into(),
        },
        ..Default::default()
    }
}

pub fn btn_mix_dock_pill(
    theme: &Theme,
    active: bool,
    open: bool,
    status: button::Status,
) -> button::Style {
    let p = palette_of(theme);
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let pressed = matches!(status, button::Status::Pressed);
    let bg = if open {
        let alpha = if p.is_light {
            if pressed { 0.14 } else { 0.10 }
        } else if pressed {
            0.19
        } else {
            0.14
        };
        if p.is_light {
            Color::from_rgba(0.0, 0.0, 0.0, alpha)
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, alpha)
        }
    } else if hovered {
        let alpha = if p.is_light {
            if pressed { 0.11 } else { 0.07 }
        } else if pressed {
            0.13
        } else {
            0.09
        };
        if p.is_light {
            Color::from_rgba(0.0, 0.0, 0.0, alpha)
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, alpha)
        }
    } else {
        Color::TRANSPARENT
    };
    let text_color = if active || open {
        p.accent
    } else if hovered {
        p.text_primary
    } else {
        p.text_muted
    };
    button::Style {
        background: Some(bg.into()),
        text_color,
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 999.0.into(),
        },
        ..Default::default()
    }
}

pub fn btn_artist_link(theme: &Theme, status: button::Status) -> button::Style {
    let p = palette_of(theme);
    let text_color = match status {
        button::Status::Hovered | button::Status::Pressed => p.text_primary,
        _ => p.text_muted,
    };
    button::Style {
        background: Some(Color::TRANSPARENT.into()),
        text_color,
        border: Border::default(),
        ..Default::default()
    }
}

pub fn btn_hotkey_cap(
    theme: &Theme,
    recording: bool,
    has_error: bool,
    status: button::Status,
) -> button::Style {
    let p = palette_of(theme);
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let (bg, border_color, text_color) = if recording {
        (
            Color {
                a: if hovered { 0.24 } else { 0.16 },
                ..p.accent
            },
            p.accent,
            if contrast_ratio(p.bg_island, p.accent) >= 3.0 {
                p.accent
            } else {
                p.text_primary
            },
        )
    } else if has_error {
        (
            Color {
                a: if hovered { 0.20 } else { 0.12 },
                ..p.danger
            },
            p.danger,
            p.danger,
        )
    } else {
        (
            p.overlay(if hovered { 0.13 } else { 0.075 }),
            if hovered {
                p.border_strong
            } else {
                p.border_subtle
            },
            p.text_primary,
        )
    };
    button::Style {
        background: Some(bg.into()),
        text_color,
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 6.0.into(),
        },
        ..Default::default()
    }
}

pub fn btn_ghost(theme: &Theme, active: bool, status: button::Status) -> button::Style {
    btn_ghost_alpha(theme, active, status, 1.0)
}

pub fn btn_ghost_alpha(
    theme: &Theme,
    active: bool,
    status: button::Status,
    alpha: f32,
) -> button::Style {
    let p = palette_of(theme);
    let (bg, border_color, border_w, text_color) = if active {
        match status {
            button::Status::Hovered => (p.overlay(0.16), p.border_strong, 1.0, p.text_primary),
            button::Status::Pressed => (p.overlay(0.20), p.border_strong, 1.0, p.text_primary),
            _ => (p.overlay(0.11), p.border_strong, 1.0, p.text_primary),
        }
    } else {
        match status {
            button::Status::Hovered => (p.overlay(0.07), p.border_subtle, 1.0, p.text_primary),
            button::Status::Pressed => (p.overlay(0.11), p.border_strong, 1.0, p.text_primary),
            _ => (Color::TRANSPARENT, Color::TRANSPARENT, 0.0, p.text_muted),
        }
    };
    button::Style {
        background: Some(with_alpha(bg, alpha).into()),
        text_color: with_alpha(text_color, alpha),
        border: Border {
            color: with_alpha(border_color, alpha),
            width: border_w,
            radius: 6.0.into(),
        },
        ..Default::default()
    }
}

pub fn input_dark(theme: &Theme, status: text_input::Status) -> text_input::Style {
    let p = palette_of(theme);
    let border_color = match status {
        text_input::Status::Focused { .. } => Color { a: 0.55, ..p.accent },
        text_input::Status::Hovered => p.border_strong,
        _ => p.border_subtle,
    };
    text_input::Style {
        background: p.bg_surface.into(),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 8.0.into(),
        },
        icon: p.text_muted,
        placeholder: p.text_muted,
        value: p.text_primary,
        selection: Color { a: 0.30, ..p.accent },
    }
}

pub fn omnibar_container(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    let (bg, border_color, radius) = match layout_of(theme) {
        ThemeLayout::LiquidGlass => (
            Color { r: 0.82, g: 0.92, b: 1.0, a: 0.11 },
            Color { r: 0.88, g: 0.95, b: 1.0, a: 0.22 },
            999.0,
        ),
        ThemeLayout::Spotify => (rgb(0x1f1f1f), p.border_subtle, 999.0),
        ThemeLayout::AppleMusic => (p.overlay(0.08), p.border_subtle, 8.0),
        ThemeLayout::StudioMatte => (p.overlay(0.06), p.border_subtle, 999.0),
    };
    container::Style {
        background: Some(bg.into()),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: radius.into(),
        },
        text_color: Some(p.text_primary),
        ..Default::default()
    }
}

pub fn omnibar_input(theme: &Theme, _status: text_input::Status) -> text_input::Style {
    let p = palette_of(theme);
    text_input::Style {
        background: Color::TRANSPARENT.into(),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 0.0.into(),
        },
        icon: p.text_muted,
        placeholder: p.text_muted,
        value: p.text_primary,
        selection: Color { a: 0.30, ..p.accent },
    }
}

pub fn artwork_placeholder(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    container::Style {
        background: Some(p.bg_elevated.into()),
        border: Border {
            color: p.border_subtle,
            width: 1.0,
            radius: 4.0.into(),
        },
        text_color: Some(p.text_muted),
        ..Default::default()
    }
}

pub fn slider_style(theme: &Theme, status: slider::Status) -> slider::Style {
    let p = palette_of(theme);
    let (handle_r, handle_bg, active_rail) = match status {
        slider::Status::Dragged => (6.0, p.text_primary, p.accent),
        slider::Status::Hovered => (6.0, p.text_primary, p.accent),
        slider::Status::Active => (4.5, p.text_primary, p.text_primary),
    };
    slider::Style {
        rail: slider::Rail {
            backgrounds: (active_rail.into(), p.overlay(0.18).into()),
            width: 4.0,
            border: Border {
                radius: 2.0.into(),
                ..Default::default()
            },
        },
        handle: slider::Handle {
            shape: slider::HandleShape::Circle { radius: handle_r },
            background: handle_bg.into(),
            border_width: 1.0,
            border_color: p.bg_base,
        },
    }
}

pub fn scrollable_style(theme: &Theme, status: scrollable::Status) -> scrollable::Style {
    let p = palette_of(theme);
    let scroller_color = match status {
        scrollable::Status::Dragged {
            is_vertical_scrollbar_dragged: true,
            ..
        }
        | scrollable::Status::Dragged {
            is_horizontal_scrollbar_dragged: true,
            ..
        } => p.accent,
        scrollable::Status::Hovered {
            is_vertical_scrollbar_hovered: true,
            ..
        }
        | scrollable::Status::Hovered {
            is_horizontal_scrollbar_hovered: true,
            ..
        } => p.overlay(0.28),
        _ => p.overlay(0.14),
    };
    let rail = scrollable::Rail {
        background: None,
        border: Border::default(),
        scroller: scrollable::Scroller {
            background: scroller_color.into(),
            border: Border {
                radius: 4.0.into(),
                ..Default::default()
            },
        },
    };
    scrollable::Style {
        container: container::Style::default(),
        vertical_rail: rail,
        horizontal_rail: rail,
        gap: None,
        auto_scroll: scrollable::AutoScroll {
            background: p.bg_elevated.into(),
            border: Border {
                color: p.border_strong,
                width: 1.0,
                radius: 6.0.into(),
            },
            shadow: Shadow::default(),
            icon: p.text_primary,
        },
    }
}

pub fn btn_window_control(theme: &Theme, status: button::Status) -> button::Style {
    let p = palette_of(theme);
    let bg = match status {
        button::Status::Hovered => p.overlay(0.10),
        button::Status::Pressed => p.overlay(0.16),
        _ => Color::TRANSPARENT,
    };
    button::Style {
        background: Some(bg.into()),
        text_color: p.text_primary,
        border: Border {
            radius: 6.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub fn btn_window_close(theme: &Theme, status: button::Status) -> button::Style {
    let p = palette_of(theme);
    let (bg, text_color) = match status {
        button::Status::Hovered => (Color::from_rgb(0.91, 0.067, 0.137), Color::WHITE),
        button::Status::Pressed => (Color::from_rgb(0.77, 0.059, 0.122), Color::WHITE),
        _ => (Color::TRANSPARENT, p.text_primary),
    };
    button::Style {
        background: Some(bg.into()),
        text_color,
        border: Border {
            radius: 6.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub fn btn_playlist_card(theme: &Theme, active: bool, status: button::Status) -> button::Style {
    let p = palette_of(theme);
    let bg = if active {
        if layout_of(theme) == ThemeLayout::AppleMusic {
            Color {
                a: match status {
                    button::Status::Hovered => 0.24,
                    button::Status::Pressed => 0.30,
                    _ => 0.18,
                },
                ..p.accent
            }
        } else {
            match status {
                button::Status::Hovered => p.overlay(0.16),
                button::Status::Pressed => p.overlay(0.22),
                _ => p.overlay(0.10),
            }
        }
    } else {
        match status {
            button::Status::Hovered => p.overlay(0.08),
            button::Status::Pressed => p.overlay(0.12),
            _ => Color::TRANSPARENT,
        }
    };
    button::Style {
        background: Some(bg.into()),
        text_color: p.text_primary,
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 8.0.into(),
        },
        ..Default::default()
    }
}

pub fn avatar_ring(theme: &Theme, active: bool) -> container::Style {
    let p = palette_of(theme);
    container::Style {
        background: Some(p.bg_elevated.into()),
        border: Border {
            color: if active { p.accent } else { p.border_strong },
            width: 1.5,
            radius: 999.0.into(),
        },
        text_color: Some(p.text_primary),
        ..Default::default()
    }
}

pub fn tooltip_surface(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    container::Style {
        background: Some(p.bg_elevated.into()),
        border: Border {
            color: p.border_strong,
            width: 1.0,
            radius: 8.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, if p.is_light { 0.14 } else { 0.42 }),
            offset: iced::Vector::new(0.0, 4.0),
            blur_radius: 14.0,
        },
        text_color: Some(p.text_primary),
        ..Default::default()
    }
}

pub fn btn_track_row(theme: &Theme, is_playing: bool, status: button::Status) -> button::Style {
    let p = palette_of(theme);
    let bg = if is_playing {
        let base = mix_color(
            p.overlay(0.06),
            p.accent,
            0.18,
            if p.is_light { 0.10 } else { 0.12 },
        );
        match status {
            button::Status::Hovered => Color {
                a: (base.a + 0.04).min(0.24),
                ..base
            },
            button::Status::Pressed => Color {
                a: (base.a + 0.07).min(0.28),
                ..base
            },
            _ => base,
        }
    } else {
        match status {
            button::Status::Hovered => p.overlay(0.055),
            button::Status::Pressed => p.overlay(0.095),
            _ => Color::TRANSPARENT,
        }
    };
    button::Style {
        background: Some(bg.into()),
        text_color: p.text_primary,
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 8.0.into(),
        },
        shadow: Shadow::default(),
        ..Default::default()
    }
}

pub fn btn_danger(theme: &Theme, status: button::Status) -> button::Style {
    let p = palette_of(theme);
    let pressed_bg = darken(p.danger, 0.15);
    let (bg, border_color, text_color) = match status {
        button::Status::Hovered => (p.danger, p.danger, on_color_for(p.danger)),
        button::Status::Pressed => (pressed_bg, pressed_bg, on_color_for(pressed_bg)),
        _ => (
            Color { a: 0.11, ..p.danger },
            Color { a: 0.28, ..p.danger },
            p.danger,
        ),
    };
    button::Style {
        background: Some(bg.into()),
        text_color,
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 8.0.into(),
        },
        shadow: Shadow::default(),
        ..Default::default()
    }
}

pub fn segmented_track(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    container::Style {
        background: Some(p.bg_base.into()),
        border: Border {
            color: p.border_subtle,
            width: 1.0,
            radius: 8.0.into(),
        },
        shadow: Shadow::default(),
        ..Default::default()
    }
}

pub fn btn_segment(theme: &Theme, active: bool, status: button::Status) -> button::Style {
    let p = palette_of(theme);
    if active {
        let bg = match status {
            button::Status::Hovered => {
                if p.is_light { darken(p.bg_elevated, 0.04) } else { lighten(p.bg_elevated, 0.08) }
            }
            button::Status::Pressed => darken(p.bg_elevated, 0.08),
            _ => p.bg_elevated,
        };
        button::Style {
            background: Some(bg.into()),
            text_color: p.text_primary,
            border: Border {
                color: p.border_strong,
                width: 1.0,
                radius: 6.0.into(),
            },
            shadow: Shadow::default(),
            ..Default::default()
        }
    } else {
        let (bg, text_color) = match status {
            button::Status::Hovered => (p.overlay(0.07), p.text_primary),
            button::Status::Pressed => (p.overlay(0.12), p.text_primary),
            _ => (Color::TRANSPARENT, p.text_muted),
        };
        button::Style {
            background: Some(bg.into()),
            text_color,
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 6.0.into(),
            },
            shadow: Shadow::default(),
            ..Default::default()
        }
    }
}

pub fn btn_panel_tab(theme: &Theme, active: bool, status: button::Status) -> button::Style {
    let p = palette_of(theme);
    let radius = match layout_of(theme) {
        ThemeLayout::Spotify | ThemeLayout::LiquidGlass => 999.0,
        ThemeLayout::AppleMusic | ThemeLayout::StudioMatte => 7.0,
    };
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let (bg, border_color, text_color) = if active {
        if p.is_glass {
            (
                Color { r: 0.84, g: 0.94, b: 1.0, a: 0.16 },
                Color { r: 0.88, g: 0.95, b: 1.0, a: 0.24 },
                p.text_primary,
            )
        } else {
            (p.bg_elevated, p.border_subtle, p.text_primary)
        }
    } else {
        (
            if hovered { p.overlay(0.08) } else { Color::TRANSPARENT },
            Color::TRANSPARENT,
            if hovered { p.text_primary } else { p.text_muted },
        )
    };
    button::Style {
        background: Some(bg.into()),
        text_color,
        border: Border {
            color: border_color,
            width: if active { 1.0 } else { 0.0 },
            radius: radius.into(),
        },
        shadow: Shadow::default(),
        ..Default::default()
    }
}

pub fn settings_group(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    let (bg, border_color, radius, shadow) = if p.is_glass {
        (
            Color { r: 0.74, g: 0.87, b: 1.0, a: 0.08 },
            Color { r: 0.80, g: 0.91, b: 1.0, a: 0.22 },
            14.0,
            Shadow::default(),
        )
    } else if p.is_light {
        (
            p.bg_elevated,
            p.border_subtle,
            12.0,
            Shadow {
                color: Color::from_rgba(0.06, 0.09, 0.16, 0.06),
                offset: iced::Vector::new(0.0, 2.0),
                blur_radius: 10.0,
            },
        )
    } else {
        (p.overlay(0.03), p.border_subtle, 12.0, Shadow::default())
    };
    container::Style {
        background: Some(bg.into()),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: radius.into(),
        },
        text_color: Some(p.text_primary),
        shadow,
        ..Default::default()
    }
}

pub fn dj_chat_surface(theme: &Theme, alpha: f32) -> container::Style {
    let p = palette_of(theme);
    let a = alpha.clamp(0.0, 1.0);
    let (grad, border_color, radius, shadow_alpha) = match layout_of(theme) {
        ThemeLayout::LiquidGlass => (
            Linear::new(Radians(std::f32::consts::PI))
                .add_stop(0.0, Color { r: 0.14, g: 0.08, b: 0.16, a: 0.90 * a })
                .add_stop(0.36, Color { r: 0.07, g: 0.08, b: 0.13, a: 0.88 * a })
                .add_stop(1.0, Color { r: 0.06, g: 0.07, b: 0.10, a: 0.92 * a }),
            Color { r: 0.95, g: 0.78, b: 0.72, a: 0.24 * a },
            18.0,
            0.46 * a,
        ),
        _ if p.is_light => (
            Linear::new(Radians(std::f32::consts::PI))
                .add_stop(0.0, mix_color(p.bg_island, rgb(0xff5500), 0.09, a))
                .add_stop(0.36, mix_color(p.bg_island, rgb(0xff5500), 0.03, a))
                .add_stop(1.0, Color { a, ..p.bg_island }),
            Color { a: p.border_strong.a * a, ..p.border_strong },
            16.0,
            0.22 * a,
        ),
        ThemeLayout::StudioMatte => (
            Linear::new(Radians(std::f32::consts::PI))
                .add_stop(0.0, Color { a, ..rgb(0x231420) })
                .add_stop(0.24, Color { a, ..rgb(0x17131b) })
                .add_stop(0.58, Color { a, ..rgb(0x111215) })
                .add_stop(1.0, Color { a, ..rgb(0x111215) }),
            Color::from_rgba(1.0, 1.0, 1.0, 0.10 * a),
            14.0,
            0.58 * a,
        ),
        _ => (
            Linear::new(Radians(std::f32::consts::PI))
                .add_stop(0.0, Color { a, ..rgb(0x231420) })
                .add_stop(0.24, Color { a, ..rgb(0x17131b) })
                .add_stop(0.58, Color { a, ..rgb(0x111215) })
                .add_stop(1.0, Color { a, ..rgb(0x111215) }),
            Color::from_rgba(1.0, 1.0, 1.0, 0.10 * a),
            16.0,
            0.58 * a,
        ),
    };
    container::Style {
        background: Some(Background::Gradient(Gradient::Linear(grad))),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: radius.into(),
        },
        text_color: Some(Color { a: p.text_primary.a * a, ..p.text_primary }),
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, shadow_alpha),
            offset: iced::Vector::new(0.0, 12.0),
            blur_radius: 36.0,
        },
        ..Default::default()
    }
}

pub fn dj_chat_backdrop(alpha: f32) -> container::Style {
    let a = alpha.clamp(0.0, 1.0);
    container::Style {
        background: Some(Color::from_rgba(0.0, 0.0, 0.0, 0.20 * a).into()),
        ..Default::default()
    }
}

pub fn dj_chat_dj_bubble(theme: &Theme, is_tail: bool, alpha: f32) -> container::Style {
    let p = palette_of(theme);
    let a = alpha.clamp(0.0, 1.0);
    let radius = Radius {
        top_left: 18.0,
        top_right: 18.0,
        bottom_right: 18.0,
        bottom_left: if is_tail { 5.0 } else { 10.0 },
    };
    let (bg, border_color) = if layout_of(theme) == ThemeLayout::LiquidGlass {
        (
            Color::from_rgba(0.92, 0.90, 1.0, 0.12 * a),
            Color::from_rgba(1.0, 1.0, 1.0, 0.11 * a),
        )
    } else if p.is_light {
        (
            Color { a, ..mix_color(p.bg_surface, p.bg_elevated, 0.5, 1.0) },
            Color { a: p.border_subtle.a * a, ..p.border_subtle },
        )
    } else {
        (
            Color::from_rgba(1.0, 1.0, 1.0, 0.085 * a),
            Color::from_rgba(1.0, 1.0, 1.0, 0.07 * a),
        )
    };
    container::Style {
        background: Some(bg.into()),
        border: Border {
            color: border_color,
            width: 1.0,
            radius,
        },
        text_color: Some(Color { a: p.text_primary.a * a, ..p.text_primary }),
        ..Default::default()
    }
}

pub fn dj_chat_user_bubble(theme: &Theme, is_tail: bool, alpha: f32) -> container::Style {
    let p = palette_of(theme);
    let a = alpha.clamp(0.0, 1.0);
    let radius = Radius {
        top_left: 18.0,
        top_right: 18.0,
        bottom_right: if is_tail { 5.0 } else { 10.0 },
        bottom_left: 18.0,
    };
    let c1 = mix_color(p.accent, rgb(0xff6b2b), 0.35, a);
    let c2 = mix_color(p.accent, rgb(0xe0425a), 0.25, a);
    let grad = Linear::new(Radians(2.4))
        .add_stop(0.0, c1)
        .add_stop(1.0, c2);
    container::Style {
        background: Some(Background::Gradient(Gradient::Linear(grad))),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius,
        },
        text_color: Some(Color { a, ..Color::WHITE }),
        ..Default::default()
    }
}

pub fn dj_chat_chapter_pill(theme: &Theme, alpha: f32) -> container::Style {
    let p = palette_of(theme);
    let a = alpha.clamp(0.0, 1.0);
    let bg = if p.is_light {
        p.overlay(0.06 * a)
    } else {
        Color::from_rgba(1.0, 1.0, 1.0, 0.055 * a)
    };
    container::Style {
        background: Some(bg.into()),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.05 * a),
            width: 1.0,
            radius: 999.0.into(),
        },
        text_color: Some(Color { a: 0.72 * a, ..p.text_muted }),
        ..Default::default()
    }
}

fn scale_bg_alpha(bg: Background, a: f32) -> Background {
    match bg {
        Background::Color(c) => Color { a: c.a * a, ..c }.into(),
        other => other,
    }
}

pub fn dj_chat_toggler(theme: &Theme, status: toggler::Status, alpha: f32) -> toggler::Style {
    let a = alpha.clamp(0.0, 1.0);
    let mut st = toggler_style(theme, status);
    st.background = scale_bg_alpha(st.background, a);
    st.foreground = scale_bg_alpha(st.foreground, a);
    st.background_border_color.a *= a;
    st.foreground_border_color.a *= a;
    st
}

pub fn dj_chat_scrollable(
    theme: &Theme,
    status: scrollable::Status,
    alpha: f32,
) -> scrollable::Style {
    let a = alpha.clamp(0.0, 1.0);
    let mut st = scrollable_style(theme, status);
    st.vertical_rail.scroller.background =
        scale_bg_alpha(st.vertical_rail.scroller.background, a);
    st.horizontal_rail.scroller.background =
        scale_bg_alpha(st.horizontal_rail.scroller.background, a);
    st
}

pub fn btn_dj_chip(
    theme: &Theme,
    active: bool,
    status: button::Status,
    alpha: f32,
) -> button::Style {
    let p = palette_of(theme);
    let a = alpha.clamp(0.0, 1.0);
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let (bg, border_color, text_color) = if p.is_light {
        let base = if active {
            Color { a: 0.16, ..p.accent }
        } else {
            p.overlay(if hovered { 0.12 } else { 0.06 })
        };
        let border = if active {
            Color { a: 0.50, ..p.accent }
        } else {
            p.border_strong
        };
        (base, border, p.text_primary)
    } else {
        let bg = if active {
            Color { a: if hovered { 0.30 } else { 0.24 }, ..p.accent }
        } else if layout_of(theme) == ThemeLayout::LiquidGlass {
            Color::from_rgba(0.92, 0.90, 1.0, if hovered { 0.18 } else { 0.10 })
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, if hovered { 0.15 } else { 0.08 })
        };
        let border = if active {
            Color { a: 0.58, ..p.accent }
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, if hovered { 0.24 } else { 0.14 })
        };
        (bg, border, Color::WHITE)
    };
    button::Style {
        background: Some(Color { a: bg.a * a, ..bg }.into()),
        text_color: Color { a: text_color.a * a, ..text_color },
        border: Border {
            color: Color { a: border_color.a * a, ..border_color },
            width: 1.0,
            radius: 999.0.into(),
        },
        ..Default::default()
    }
}

pub fn dj_chat_input_pill(theme: &Theme, alpha: f32) -> container::Style {
    let p = palette_of(theme);
    let a = alpha.clamp(0.0, 1.0);
    let (bg, border_color) = if layout_of(theme) == ThemeLayout::LiquidGlass {
        (
            Color::from_rgba(0.06, 0.07, 0.12, 0.60),
            Color::from_rgba(0.95, 0.84, 0.88, 0.22),
        )
    } else if p.is_light {
        (p.bg_surface, p.border_strong)
    } else {
        (rgb(0x1d1c22), Color::from_rgba(1.0, 1.0, 1.0, 0.12))
    };
    container::Style {
        background: Some(Color { a: bg.a * a, ..bg }.into()),
        border: Border {
            color: Color { a: border_color.a * a, ..border_color },
            width: 1.0,
            radius: 999.0.into(),
        },
        text_color: Some(Color { a: p.text_primary.a * a, ..p.text_primary }),
        ..Default::default()
    }
}

pub fn dj_chat_text_input(
    theme: &Theme,
    _status: text_input::Status,
    alpha: f32,
) -> text_input::Style {
    let p = palette_of(theme);
    let a = alpha.clamp(0.0, 1.0);
    let placeholder = if p.is_light {
        p.text_muted
    } else {
        Color::from_rgba(1.0, 1.0, 1.0, 0.48)
    };
    text_input::Style {
        background: Color::TRANSPARENT.into(),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 999.0.into(),
        },
        icon: Color { a: p.text_muted.a * a, ..p.text_muted },
        placeholder: Color { a: placeholder.a * a, ..placeholder },
        value: Color { a: p.text_primary.a * a, ..p.text_primary },
        selection: Color { a: 0.32 * a, ..p.accent },
    }
}

pub fn btn_dj_send(
    theme: &Theme,
    enabled: bool,
    status: button::Status,
    alpha: f32,
) -> button::Style {
    let p = palette_of(theme);
    let a = alpha.clamp(0.0, 1.0);
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let (bg, text_color) = if enabled {
        let base = if hovered {
            mix_color(p.accent, Color::WHITE, 0.14, 1.0)
        } else {
            p.accent
        };
        (base, Color::WHITE)
    } else if p.is_light {
        (p.overlay(0.10), p.text_muted)
    } else {
        (
            Color::from_rgba(1.0, 1.0, 1.0, if hovered { 0.14 } else { 0.10 }),
            Color::from_rgba(1.0, 1.0, 1.0, 0.42),
        )
    };
    button::Style {
        background: Some(Color { a: bg.a * a, ..bg }.into()),
        text_color: Color { a: text_color.a * a, ..text_color },
        border: Border {
            radius: 999.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub fn onboarding_backdrop_alpha(theme: &Theme, alpha: f32) -> container::Style {
    let p = palette_of(theme);
    let bg = if layout_of(theme) == ThemeLayout::LiquidGlass {
        Color::from_rgba8(4, 8, 16, 0.48)
    } else if p.is_light {
        Color::from_rgba8(18, 22, 34, 0.46)
    } else {
        Color::from_rgba8(4, 6, 12, 0.68)
    };
    container::Style {
        background: Some(with_alpha(bg, alpha).into()),
        ..Default::default()
    }
}

pub fn onboarding_modal_surface_alpha(theme: &Theme, alpha: f32) -> container::Style {
    let p = palette_of(theme);
    let (bg, border_color, radius) = if layout_of(theme) == ThemeLayout::LiquidGlass {
        (
            Color { r: 0.06, g: 0.10, b: 0.18, a: 0.86 },
            Color { r: 0.88, g: 0.95, b: 1.0, a: 0.28 },
            18.0,
        )
    } else {
        (p.bg_island, p.border_strong, 12.0)
    };
    container::Style {
        background: Some(with_alpha(bg, alpha).into()),
        border: Border {
            color: with_alpha(border_color, alpha),
            width: 1.0,
            radius: radius.into(),
        },
        text_color: Some(with_alpha(p.text_primary, alpha)),
        shadow: Shadow {
            color: Color::from_rgba(
                0.0,
                0.0,
                0.0,
                (if p.is_light { 0.22 } else { 0.48 }) * alpha.clamp(0.0, 1.0),
            ),
            offset: iced::Vector::new(0.0, 12.0),
            blur_radius: 32.0,
        },
        ..Default::default()
    }
}

pub fn btn_onboarding_card(
    theme: &Theme,
    selected: bool,
    status: button::Status,
) -> button::Style {
    let p = palette_of(theme);
    let (bg, border_color, border_w) = if selected {
        let fill = match status {
            button::Status::Hovered => Color { a: if p.is_light { 0.14 } else { 0.18 }, ..p.accent },
            button::Status::Pressed => Color { a: if p.is_light { 0.18 } else { 0.22 }, ..p.accent },
            _ => Color { a: if p.is_light { 0.10 } else { 0.13 }, ..p.accent },
        };
        (fill, p.accent, 1.5)
    } else {
        match status {
            button::Status::Hovered => (p.overlay(if p.is_glass { 0.12 } else { 0.08 }), p.border_strong, 1.0),
            button::Status::Pressed => (p.overlay(if p.is_glass { 0.16 } else { 0.12 }), p.border_strong, 1.0),
            _ => (p.overlay(if p.is_glass { 0.06 } else { 0.03 }), p.border_subtle, 1.0),
        }
    };
    button::Style {
        background: Some(bg.into()),
        text_color: p.text_primary,
        border: Border {
            color: border_color,
            width: border_w,
            radius: 9.0.into(),
        },
        shadow: Shadow::default(),
        ..Default::default()
    }
}

pub fn toggler_style(theme: &Theme, status: toggler::Status) -> toggler::Style {
    toggler_style_alpha(theme, status, 1.0)
}

pub fn toggler_style_alpha(
    theme: &Theme,
    status: toggler::Status,
    alpha: f32,
) -> toggler::Style {
    let p = palette_of(theme);
    let (background, foreground, border_w, border_color) = match status {
        toggler::Status::Active { is_toggled: true } => {
            (p.accent, p.on_accent, 0.0, Color::TRANSPARENT)
        }
        toggler::Status::Hovered { is_toggled: true } => (
            if p.is_light { darken(p.accent, 0.08) } else { lighten(p.accent, 0.12) },
            p.on_accent,
            1.0,
            p.overlay(0.22),
        ),
        toggler::Status::Active { is_toggled: false } => {
            (p.bg_elevated, p.text_muted, 1.0, p.border_strong)
        }
        toggler::Status::Hovered { is_toggled: false } => (
            if p.is_light { darken(p.bg_elevated, 0.06) } else { lighten(p.bg_elevated, 0.08) },
            p.text_primary,
            1.0,
            p.overlay(0.25),
        ),
        toggler::Status::Disabled { is_toggled: true } => {
            (Color { a: 0.45, ..p.accent }, p.bg_surface, 0.0, Color::TRANSPARENT)
        }
        toggler::Status::Disabled { is_toggled: false } => {
            (p.bg_surface, p.text_muted, 1.0, p.border_subtle)
        }
    };
    toggler::Style {
        background: with_alpha(background, alpha).into(),
        background_border_width: border_w,
        background_border_color: with_alpha(border_color, alpha),
        foreground: with_alpha(foreground, alpha).into(),
        foreground_border_width: 0.0,
        foreground_border_color: Color::TRANSPARENT,
        text_color: None,
        border_radius: None,
        padding_ratio: 0.14,
    }
}

pub fn pick_list_style(theme: &Theme, status: pick_list::Status) -> pick_list::Style {
    let p = palette_of(theme);
    let (bg, border_color, handle_color) = match status {
        pick_list::Status::Active => (p.bg_surface, p.border_subtle, p.text_muted),
        pick_list::Status::Hovered => (p.bg_elevated, p.border_strong, p.text_primary),
        pick_list::Status::Opened { .. } => {
            (p.bg_elevated, Color { a: 0.55, ..p.accent }, p.accent)
        }
    };
    pick_list::Style {
        text_color: p.text_primary,
        placeholder_color: p.text_muted,
        handle_color,
        background: bg.into(),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 8.0.into(),
        },
    }
}

pub fn pick_list_menu_style(theme: &Theme) -> menu::Style {
    let p = palette_of(theme);
    menu::Style {
        background: if p.is_glass {
            Color { r: 0.07, g: 0.11, b: 0.20, a: 0.92 }.into()
        } else {
            p.bg_elevated.into()
        },
        border: Border {
            color: p.border_strong,
            width: 1.0,
            radius: 10.0.into(),
        },
        text_color: p.text_primary,
        selected_text_color: p.text_primary,
        selected_background: p.overlay(0.12).into(),
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, if p.is_light { 0.16 } else { 0.44 }),
            offset: iced::Vector::new(0.0, 8.0),
            blur_radius: 24.0,
        },
    }
}

pub fn eq_graph_surface(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    container::Style {
        background: Some(p.bg_base.into()),
        border: Border {
            color: p.border_subtle,
            width: 1.0,
            radius: 8.0.into(),
        },
        shadow: Shadow::default(),
        ..Default::default()
    }
}

pub fn queue_now_playing_card(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    container::Style {
        background: Some(p.overlay(0.055).into()),
        border: Border {
            color: p.border_subtle,
            width: 1.0,
            radius: 10.0.into(),
        },
        shadow: Shadow::default(),
        text_color: Some(p.text_primary),
        ..Default::default()
    }
}

pub fn queue_next_preview_card(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    container::Style {
        background: Some(p.overlay(0.035).into()),
        border: Border {
            color: p.border_subtle,
            width: 1.0,
            radius: 10.0.into(),
        },
        shadow: Shadow::default(),
        text_color: Some(p.text_primary),
        ..Default::default()
    }
}

pub fn queue_search_input(theme: &Theme, status: text_input::Status) -> text_input::Style {
    let p = palette_of(theme);
    let radius = match layout_of(theme) {
        ThemeLayout::Spotify | ThemeLayout::LiquidGlass => 999.0,
        ThemeLayout::AppleMusic | ThemeLayout::StudioMatte => 8.0,
    };
    let border_color = match status {
        text_input::Status::Focused { .. } => Color { a: 0.55, ..p.accent },
        text_input::Status::Hovered => p.border_strong,
        _ => Color::TRANSPARENT,
    };
    text_input::Style {
        background: p.overlay(0.05).into(),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: radius.into(),
        },
        icon: p.text_muted,
        placeholder: p.text_muted,
        value: p.text_primary,
        selection: Color { a: 0.30, ..p.accent },
    }
}

pub fn btn_collapsed_playlist_tile(
    theme: &Theme,
    active: bool,
    status: button::Status,
) -> button::Style {
    let p = palette_of(theme);
    let (bg, border_color, border_w) = if active {
        let alpha = match status {
            button::Status::Hovered => 0.22,
            button::Status::Pressed => 0.28,
            _ => 0.14,
        };
        (
            Color { a: alpha, ..p.accent },
            Color { a: 0.75, ..p.accent },
            1.5,
        )
    } else {
        let bg = match status {
            button::Status::Hovered => p.overlay(0.10),
            button::Status::Pressed => p.overlay(0.16),
            _ => Color::TRANSPARENT,
        };
        (bg, Color::TRANSPARENT, 0.0)
    };
    button::Style {
        background: Some(bg.into()),
        text_color: p.text_primary,
        border: Border {
            color: border_color,
            width: border_w,
            radius: 10.0.into(),
        },
        shadow: Shadow::default(),
        ..Default::default()
    }
}

pub fn btn_icon_muted(theme: &Theme, status: button::Status) -> button::Style {
    let p = palette_of(theme);
    let bg = match status {
        button::Status::Hovered => p.overlay(0.10),
        button::Status::Pressed => p.overlay(0.16),
        _ => Color::TRANSPARENT,
    };
    button::Style {
        background: Some(bg.into()),
        text_color: p.text_muted,
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 6.0.into(),
        },
        shadow: Shadow::default(),
        ..Default::default()
    }
}

pub fn btn_icon_toggle(theme: &Theme, status: button::Status) -> button::Style {
    let p = palette_of(theme);
    match status {
        button::Status::Hovered => button::Style {
            background: Some(p.overlay(0.08).into()),
            text_color: p.text_primary,
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 8.0.into(),
            },
            shadow: Shadow::default(),
            ..Default::default()
        },
        button::Status::Pressed => button::Style {
            background: Some(p.overlay(0.14).into()),
            text_color: p.text_primary,
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 8.0.into(),
            },
            shadow: Shadow::default(),
            ..Default::default()
        },
        _ => button::Style {
            background: Some(Color::TRANSPARENT.into()),
            text_color: p.text_primary,
            border: Border::default(),
            shadow: Shadow::default(),
            ..Default::default()
        },
    }
}

pub fn context_menu_surface_alpha(theme: &Theme, alpha: f32, radius: f32) -> container::Style {
    let p = palette_of(theme);
    let a = alpha.clamp(0.0, 1.0);
    let bg = if p.is_glass {
        Color { r: 0.07, g: 0.11, b: 0.20, a: 0.92 }
    } else {
        p.bg_elevated
    };
    container::Style {
        background: Some(with_alpha(bg, a).into()),
        border: Border {
            color: with_alpha(p.border_strong, a),
            width: 1.0,
            radius: radius.into(),
        },
        text_color: Some(with_alpha(p.text_primary, a)),
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, (if p.is_light { 0.18 } else { 0.48 }) * a),
            offset: iced::Vector::new(0.0, 10.0),
            blur_radius: 28.0,
        },
        ..Default::default()
    }
}

pub fn btn_context_menu_item_alpha(
    theme: &Theme,
    danger: bool,
    status: button::Status,
    alpha: f32,
) -> button::Style {
    let p = palette_of(theme);
    let (bg, text_color) = if danger {
        let bg = match status {
            button::Status::Hovered => Color { a: 0.14, ..p.danger },
            button::Status::Pressed => Color { a: 0.22, ..p.danger },
            _ => Color::TRANSPARENT,
        };
        (bg, p.danger)
    } else {
        let bg = match status {
            button::Status::Hovered => p.overlay(0.09),
            button::Status::Pressed => p.overlay(0.14),
            _ => Color::TRANSPARENT,
        };
        (bg, p.text_primary)
    };
    button::Style {
        background: Some(with_alpha(bg, alpha).into()),
        text_color: with_alpha(text_color, alpha),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 7.0.into(),
        },
        shadow: Shadow::default(),
        ..Default::default()
    }
}


pub fn toast_surface_alpha(theme: &Theme, alpha: f32) -> container::Style {
    let p = palette_of(theme);
    let a = alpha.clamp(0.0, 1.0);
    let bg = if p.is_glass {
        Color { r: 0.08, g: 0.12, b: 0.22, a: 0.92 }
    } else {
        p.bg_elevated
    };
    container::Style {
        background: Some(with_alpha(bg, a).into()),
        border: Border {
            color: with_alpha(p.border_strong, a),
            width: 1.0,
            radius: 999.0.into(),
        },
        text_color: Some(with_alpha(p.text_primary, a)),
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, (if p.is_light { 0.16 } else { 0.44 }) * a),
            offset: iced::Vector::new(0.0, 8.0),
            blur_radius: 22.0,
        },
        ..Default::default()
    }
}

pub fn btn_table_header(theme: &Theme, active: bool, status: button::Status) -> button::Style {
    let p = palette_of(theme);
    let text_color = if active {
        p.accent
    } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        p.text_primary
    } else {
        p.text_muted
    };
    button::Style {
        background: None,
        text_color,
        border: Border::default(),
        shadow: Shadow::default(),
        ..Default::default()
    }
}

pub fn fullscreen_ambient_surface_blended(
    theme: &Theme,
    dominant: Option<[u8; 3]>,
    blend: f32,
    alpha: f32,
) -> container::Style {
    let p = palette_of(theme);
    let a = alpha.clamp(0.0, 1.0);
    let b = blend.clamp(0.0, 1.0);
    let (bg, top_tint) = if let Some(rgb_dom) = dominant
        && b > 0.005
    {
        let dom = clamped_ambient_dom(rgb_dom, p.is_light);
        let bg_t = (if p.is_light { 0.11 } else { 0.16 }) * b;
        let top_t = (if p.is_light { 0.22 } else { 0.30 }) * b;
        (
            mix_color(p.bg_base, dom, bg_t, a),
            mix_color(p.bg_base, dom, top_t, a),
        )
    } else {
        (with_alpha(p.bg_base, a), with_alpha(p.bg_island, a))
    };
    let grad = Linear::new(Radians(std::f32::consts::PI))
        .add_stop(0.0, top_tint)
        .add_stop(0.62, bg)
        .add_stop(1.0, with_alpha(p.bg_base, a));
    container::Style {
        background: Some(grad.into()),
        text_color: Some(with_alpha(p.text_primary, a)),
        ..Default::default()
    }
}

pub fn btn_subtle_alpha(theme: &Theme, status: button::Status, alpha: f32) -> button::Style {
    let a = alpha.clamp(0.0, 1.0);
    let mut st = btn_subtle(theme, status);
    st.background = st.background.map(|b| match b {
        Background::Color(c) => with_alpha(c, a).into(),
        other => other,
    });
    st.text_color = with_alpha(st.text_color, a);
    st.border.color = with_alpha(st.border.color, a);
    st
}

pub fn btn_lyric_line_animated(
    theme: &Theme,
    focus_t: f32,
    depth_alpha: f32,
    alpha: f32,
    status: button::Status,
) -> button::Style {
    let p = palette_of(theme);
    let f = focus_t.clamp(0.0, 1.0);
    let a = alpha.clamp(0.0, 1.0);
    let depth = depth_alpha.clamp(0.20, 1.0);
    let hover = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let hover_alpha = p.overlay(if p.is_light { 0.06 } else { 0.08 });
    let bg = if f > 0.01 {
        Some(
            Color {
                a: (0.14 * f + if hover { 0.04 * (1.0 - f) } else { 0.0 }) * a,
                ..p.accent
            }
            .into(),
        )
    } else if hover {
        Some(with_alpha(hover_alpha, a).into())
    } else {
        None
    };
    let text_mix = if hover { f.max(0.85) } else { f };
    let text_a = if hover { a } else { a * depth };
    let text_color = mix_color(p.text_muted, p.text_primary, text_mix, text_a);
    button::Style {
        background: bg,
        text_color,
        border: Border {
            color: with_alpha(p.accent, f * a),
            width: if f > 0.05 { 1.0 } else { 0.0 },
            radius: 6.0.into(),
        },
        ..Default::default()
    }
}

pub fn queue_drop_indicator(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    container::Style {
        background: Some(p.accent.into()),
        border: Border {
            radius: 1.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub fn boot_splash_surface_alpha(theme: &Theme, alpha: f32) -> container::Style {
    let p = palette_of(theme);
    let a = alpha.clamp(0.0, 1.0);
    let top = mix_color(p.bg_base, p.accent, if p.is_light { 0.08 } else { 0.12 }, a);
    let grad = Linear::new(Radians(std::f32::consts::PI))
        .add_stop(0.0, top)
        .add_stop(0.48, with_alpha(p.bg_base, a))
        .add_stop(1.0, with_alpha(p.bg_island, a));
    container::Style {
        background: Some(grad.into()),
        text_color: Some(with_alpha(p.text_primary, a)),
        ..Default::default()
    }
}

pub fn fx_badge_pill(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    let bg = mix_color(p.bg_base, p.accent, if p.is_light { 0.14 } else { 0.24 }, 0.92);
    let text_color = if contrast_ratio(bg, p.accent) >= 3.0 {
        p.accent
    } else {
        p.text_primary
    };
    container::Style {
        background: Some(bg.into()),
        text_color: Some(text_color),
        border: Border {
            color: Color { a: 0.55, ..p.accent },
            width: 1.0,
            radius: 999.0.into(),
        },
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static TEST_PALETTE_LOCK: Mutex<()> = Mutex::new(());

    struct OverrideGuard;
    impl Drop for OverrideGuard {
        fn drop(&mut self) {
            set_palette_override(None);
        }
    }

    #[test]
    fn palette_of_roundtrips_all_themes() {
        let _lock = TEST_PALETTE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = OverrideGuard;
        set_palette_override(None);
        for &mode in ThemeMode::all() {
            let expected = palette(mode);
            let actual = palette_of(&build_theme(mode));
            assert!(
                color_approx_eq(expected.bg_base, actual.bg_base),
                "bg_base mismatch for {mode:?}"
            );
            assert!(
                color_approx_eq(expected.accent, actual.accent),
                "accent mismatch for {mode:?}"
            );
            assert!(
                color_approx_eq(expected.play_cta_bg, actual.play_cta_bg),
                "play_cta_bg mismatch for {mode:?}"
            );
        }
    }

    #[test]
    fn parse_hex_color_validates_strict_six_hex_digits() {
        let c = parse_hex_color("#ff5500").unwrap();
        assert!(color_approx_eq(c, rgb(0xff5500)));
        let c2 = parse_hex_color("1a2B3c").unwrap();
        assert!(color_approx_eq(c2, rgb(0x1a2b3c)));
        let c3 = parse_hex_color(" #000000 ").unwrap();
        assert!(color_approx_eq(c3, rgb(0x000000)));

        for bad in ["", "#", "#fff", "12345", "#1234567", "##112233", "#gggggg", "rgb(1,2,3)", "12 34 56"] {
            assert_eq!(parse_hex_color(bad), None, "expected None for {bad:?}");
        }
    }

    #[test]
    fn set_palette_override_applies_and_resets_cleanly() {
        let _lock = TEST_PALETTE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = OverrideGuard;
        let base = base_palette(ThemeMode::TrueShuffleDark);

        set_palette_override(Some(PaletteOverride {
            bg_base: parse_hex_color("#f0f0f0"),
            bg_island: parse_hex_color("#e5e5e5"),
            bg_surface: None,
            bg_elevated: parse_hex_color("#ffffff"),
            text_primary: parse_hex_color("#111111"),
            text_muted: None,
            accent: parse_hex_color("#00ffcc"),
        }));
        assert!(active_palette_override().is_some());

        let overridden = palette(ThemeMode::TrueShuffleDark);
        assert!(overridden.is_light);
        assert!(color_approx_eq(overridden.bg_base, rgb(0xf0f0f0)));
        assert!(color_approx_eq(overridden.bg_island, rgb(0xe5e5e5)));
        assert!(color_approx_eq(overridden.bg_surface, base.bg_surface));
        assert!(color_approx_eq(overridden.bg_elevated, rgb(0xffffff)));
        assert!(color_approx_eq(overridden.text_primary, rgb(0x111111)));
        assert!(color_approx_eq(overridden.text_muted, base.text_muted));
        assert!(color_approx_eq(overridden.accent, rgb(0x00ffcc)));
        assert!(color_approx_eq(overridden.on_accent, rgb(0x111111)));
        assert!(color_approx_eq(overridden.play_cta_bg, rgb(0x18181b)));
        assert!(color_approx_eq(overridden.play_cta_fg, rgb(0xffffff)));

        let roundtripped = palette_of(&build_theme(ThemeMode::TrueShuffleDark));
        assert!(color_approx_eq(roundtripped.bg_base, rgb(0xf0f0f0)));
        assert!(color_approx_eq(roundtripped.accent, rgb(0x00ffcc)));

        // Dark bg_base + dark accent -> dark mode with white on_accent and darkened dock.
        set_palette_override(Some(PaletteOverride {
            bg_base: parse_hex_color("#202020"),
            accent: parse_hex_color("#220044"),
            ..Default::default()
        }));
        let dark_ov = palette(ThemeMode::CatppuccinLatte);
        assert!(!dark_ov.is_light);
        assert!(color_approx_eq(dark_ov.on_accent, rgb(0xffffff)));
        assert!(dark_ov.bg_dock.r < dark_ov.bg_base.r);
        assert!(dark_ov.bg_top_tint.r > dark_ov.bg_base.r);
        assert!(color_approx_eq(dark_ov.play_cta_bg, rgb(0xffffff)));
        assert!(color_approx_eq(dark_ov.play_cta_fg, rgb(0x202020)));

        set_palette_override(None);
        assert!(active_palette_override().is_none());
        let reset = palette(ThemeMode::TrueShuffleDark);
        assert!(color_approx_eq(reset.bg_base, base.bg_base));
        assert!(color_approx_eq(reset.accent, base.accent));
        assert_eq!(reset.is_light, base.is_light);
    }

    #[test]
    fn palette_of_preserves_theme_identity_under_bg_and_accent_override() {
        let _lock = TEST_PALETTE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = OverrideGuard;
        let nord_base = base_palette(ThemeMode::Nord);

        set_palette_override(Some(PaletteOverride {
            bg_base: parse_hex_color("#121314"),
            accent: parse_hex_color("#00aaff"),
            ..Default::default()
        }));

        let resolved = palette_of(&build_theme(ThemeMode::Nord));
        assert!(color_approx_eq(resolved.bg_base, rgb(0x121314)));
        assert!(color_approx_eq(resolved.accent, rgb(0x00aaff)));
        assert!(color_approx_eq(resolved.bg_island, nord_base.bg_island));
        assert!(color_approx_eq(resolved.text_primary, nord_base.text_primary));

        set_palette_override(None);
    }

    #[test]
    fn btn_danger_contrast_is_readable_across_all_themes() {
        let _lock = TEST_PALETTE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = OverrideGuard;
        set_palette_override(None);
        for &mode in ThemeMode::all() {
            let th = build_theme(mode);
            for status in [button::Status::Hovered, button::Status::Pressed] {
                let st = btn_danger(&th, status);
                let Some(Background::Color(bg)) = st.background else {
                    panic!("expected solid background for {mode:?} {status:?}");
                };
                let ratio = contrast_ratio(bg, st.text_color);
                assert!(
                    ratio >= 4.5,
                    "btn_danger contrast {ratio:.2} < 4.5 for {mode:?} {status:?}"
                );
            }
        }
    }

    #[test]
    fn fullscreen_ambient_surface_clamps_bright_cover_rgb() {
        let _lock = TEST_PALETTE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = OverrideGuard;
        set_palette_override(None);

        let dark_clamped = clamped_ambient_dom([255, 255, 255], false);
        assert!(
            relative_luminance(dark_clamped) <= 0.36,
            "dark ambient cover should clamp white luminance, got {}",
            relative_luminance(dark_clamped)
        );
        let dark_theme = build_theme(ThemeMode::TrueShuffleDark);
        let fs_dark = fullscreen_ambient_surface_blended(&dark_theme, Some([255, 255, 255]), 1.0, 1.0);
        if let Some(Background::Gradient(Gradient::Linear(g))) = fs_dark.background {
            let first = g.stops[0].expect("top tint stop").color;
            assert!(
                relative_luminance(first) < 0.20,
                "dark fullscreen top tint too bright: {}",
                relative_luminance(first)
            );
        } else {
            panic!("expected linear gradient background");
        }

        let light_clamped = clamped_ambient_dom([0, 0, 0], true);
        assert!(
            relative_luminance(light_clamped) >= 0.38,
            "light ambient cover should lift black luminance, got {}",
            relative_luminance(light_clamped)
        );

        let active_lyric =
            btn_lyric_line_animated(&dark_theme, 1.0, 1.0, 1.0, button::Status::Active);
        assert_eq!(active_lyric.border.width, 1.0);

        let pill = fx_badge_pill(&dark_theme);
        if let Some(Background::Color(bg)) = pill.background {
            assert!(bg.a >= 0.9);
        } else {
            panic!("expected solid color backing on fx_badge_pill");
        }
    }

    #[test]
    fn mode_lookup_matches_all_themes_and_override_cache_resets() {
        let _lock = TEST_PALETTE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = OverrideGuard;
        set_palette_override(None);

        for &mode in ThemeMode::all() {
            assert_eq!(mode_from_theme_name(mode.display_name()), Some(mode));
        }

        let base = palette(ThemeMode::TrueShuffleDark);
        let custom_accent = rgb(0x11aaee);
        set_palette_override(Some(PaletteOverride {
            accent: Some(custom_accent),
            ..Default::default()
        }));
        assert!(color_approx_eq(
            palette(ThemeMode::TrueShuffleDark).accent,
            custom_accent
        ));
        assert!(color_approx_eq(
            palette(ThemeMode::Nord).accent,
            custom_accent
        ));
        set_palette_override(None);
        assert!(color_approx_eq(
            palette(ThemeMode::TrueShuffleDark).accent,
            base.accent
        ));
    }
}
