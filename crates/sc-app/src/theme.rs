use iced::font::{Family, Stretch, Style, Weight};
use iced::gradient::Linear;
use iced::overlay::menu;
use iced::theme::Palette;
use iced::widget::{button, container, pick_list, scrollable, slider, text_input, toggler};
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
    pub bg_base: Color,
    pub bg_top_tint: Color,
    pub bg_sidebar: Color,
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

pub const fn palette(mode: ThemeMode) -> ThemePalette {
    match mode {
        ThemeMode::TrueShuffleDark => ThemePalette {
            is_light: false,
            bg_base: rgb(0x090a0e),
            bg_top_tint: rgb(0x181c2b),
            bg_sidebar: rgb(0x0b0c11),
            bg_island: rgb(0x101219),
            bg_surface: rgb(0x141720),
            bg_elevated: rgb(0x1c202d),
            bg_dock: rgb(0x131620),
            border_subtle: Color { r: 1.0, g: 1.0, b: 1.0, a: 0.07 },
            border_strong: Color { r: 1.0, g: 1.0, b: 1.0, a: 0.14 },
            text_primary: rgb(0xeef1f8),
            text_muted: rgb(0x7c8499),
            accent: rgb(0xaebaf3),
            on_accent: rgb(0x090a0e),
            success: rgb(0x6ee7b7),
            warning: rgb(0xfbbf24),
            danger: rgb(0xf87171),
            hover_rgb: (1.0, 1.0, 1.0),
            likes_grad: (rgb(0x2e3b6b), rgb(0x181e36)),
        },
        ThemeMode::SoundCloudOrange => ThemePalette {
            is_light: false,
            bg_base: rgb(0x0b0908),
            bg_top_tint: rgb(0x24120a),
            bg_sidebar: rgb(0x0e0b0a),
            bg_island: rgb(0x13100e),
            bg_surface: rgb(0x191412),
            bg_elevated: rgb(0x231c18),
            bg_dock: rgb(0x161210),
            border_subtle: Color { r: 1.0, g: 1.0, b: 1.0, a: 0.07 },
            border_strong: Color { r: 1.0, g: 1.0, b: 1.0, a: 0.15 },
            text_primary: rgb(0xf5f1ee),
            text_muted: rgb(0x998a82),
            accent: rgb(0xff5500),
            on_accent: rgb(0xffffff),
            success: rgb(0x6ee7b7),
            warning: rgb(0xfbbf24),
            danger: rgb(0xf87171),
            hover_rgb: (1.0, 1.0, 1.0),
            likes_grad: (rgb(0x9a3406), rgb(0x2b1208)),
        },
        ThemeMode::CatppuccinMocha => ThemePalette {
            is_light: false,
            bg_base: rgb(0x11111b),
            bg_top_tint: rgb(0x1e1e2e),
            bg_sidebar: rgb(0x14141f),
            bg_island: rgb(0x181825),
            bg_surface: rgb(0x1e1e2e),
            bg_elevated: rgb(0x313244),
            bg_dock: rgb(0x181825),
            border_subtle: Color { r: 0.80, g: 0.84, b: 0.96, a: 0.08 },
            border_strong: Color { r: 0.80, g: 0.84, b: 0.96, a: 0.16 },
            text_primary: rgb(0xcdd6f4),
            text_muted: rgb(0xa6adc8),
            accent: rgb(0xcba6f7),
            on_accent: rgb(0x11111b),
            success: rgb(0xa6e3a1),
            warning: rgb(0xf9e2af),
            danger: rgb(0xf38ba8),
            hover_rgb: (1.0, 1.0, 1.0),
            likes_grad: (rgb(0x58427c), rgb(0x262138)),
        },
        ThemeMode::CatppuccinMacchiato => ThemePalette {
            is_light: false,
            bg_base: rgb(0x181926),
            bg_top_tint: rgb(0x24273a),
            bg_sidebar: rgb(0x1b1d2b),
            bg_island: rgb(0x1e2030),
            bg_surface: rgb(0x24273a),
            bg_elevated: rgb(0x363a4f),
            bg_dock: rgb(0x1e2030),
            border_subtle: Color { r: 0.79, g: 0.83, b: 0.96, a: 0.08 },
            border_strong: Color { r: 0.79, g: 0.83, b: 0.96, a: 0.16 },
            text_primary: rgb(0xcad3f5),
            text_muted: rgb(0xa5adcb),
            accent: rgb(0xc6a0f6),
            on_accent: rgb(0x181926),
            success: rgb(0xa6da95),
            warning: rgb(0xeed49f),
            danger: rgb(0xed8796),
            hover_rgb: (1.0, 1.0, 1.0),
            likes_grad: (rgb(0x5b467f), rgb(0x29263c)),
        },
        ThemeMode::CatppuccinLatte => ThemePalette {
            is_light: true,
            bg_base: rgb(0xdce0e8),
            bg_top_tint: rgb(0xe6e9ef),
            bg_sidebar: rgb(0xe3e6ed),
            bg_island: rgb(0xeff1f5),
            bg_surface: rgb(0xe6e9ef),
            bg_elevated: rgb(0xccd0da),
            bg_dock: rgb(0xeff1f5),
            border_subtle: Color {
                r: 0x4c as f32 / 255.0,
                g: 0x4f as f32 / 255.0,
                b: 0x69 as f32 / 255.0,
                a: 0.12,
            },
            border_strong: Color {
                r: 0x4c as f32 / 255.0,
                g: 0x4f as f32 / 255.0,
                b: 0x69 as f32 / 255.0,
                a: 0.24,
            },
            text_primary: rgb(0x4c4f69),
            text_muted: rgb(0x6c6f85),
            accent: rgb(0x8839ef),
            on_accent: rgb(0xffffff),
            success: rgb(0x40a02b),
            warning: rgb(0xdf8e1d),
            danger: rgb(0xd20f39),
            hover_rgb: (0.0, 0.0, 0.0),
            likes_grad: (rgb(0x8839ef), rgb(0x5e2ca5)),
        },
        ThemeMode::TokyoNight => ThemePalette {
            is_light: false,
            bg_base: rgb(0x16161e),
            bg_top_tint: rgb(0x22253a),
            bg_sidebar: rgb(0x181922),
            bg_island: rgb(0x1a1b26),
            bg_surface: rgb(0x24283b),
            bg_elevated: rgb(0x2f3549),
            bg_dock: rgb(0x1f2335),
            border_subtle: Color { r: 0.75, g: 0.79, b: 0.96, a: 0.08 },
            border_strong: Color { r: 0.75, g: 0.79, b: 0.96, a: 0.16 },
            text_primary: rgb(0xc0caf5),
            text_muted: rgb(0x787c99),
            accent: rgb(0x7aa2f7),
            on_accent: rgb(0x16161e),
            success: rgb(0x9ece6a),
            warning: rgb(0xe0af68),
            danger: rgb(0xf7768e),
            hover_rgb: (1.0, 1.0, 1.0),
            likes_grad: (rgb(0x3d59a1), rgb(0x1f2641)),
        },
        ThemeMode::Dracula => ThemePalette {
            is_light: false,
            bg_base: rgb(0x1d1e28),
            bg_top_tint: rgb(0x2e2640),
            bg_sidebar: rgb(0x22232f),
            bg_island: rgb(0x282a36),
            bg_surface: rgb(0x313444),
            bg_elevated: rgb(0x44475a),
            bg_dock: rgb(0x252734),
            border_subtle: Color { r: 0.97, g: 0.97, b: 0.95, a: 0.08 },
            border_strong: Color { r: 0.97, g: 0.97, b: 0.95, a: 0.16 },
            text_primary: rgb(0xf8f8f2),
            text_muted: rgb(0x929fc9),
            accent: rgb(0xbd93f9),
            on_accent: rgb(0x1d1e28),
            success: rgb(0x50fa7b),
            warning: rgb(0xf1fa8c),
            danger: rgb(0xff5555),
            hover_rgb: (1.0, 1.0, 1.0),
            likes_grad: (rgb(0x62479b), rgb(0x2d2444)),
        },
        ThemeMode::Nord => ThemePalette {
            is_light: false,
            bg_base: rgb(0x242933),
            bg_top_tint: rgb(0x2e3746),
            bg_sidebar: rgb(0x292f3b),
            bg_island: rgb(0x2e3440),
            bg_surface: rgb(0x3b4252),
            bg_elevated: rgb(0x434c5e),
            bg_dock: rgb(0x2b303b),
            border_subtle: Color { r: 0.93, g: 0.94, b: 0.96, a: 0.08 },
            border_strong: Color { r: 0.93, g: 0.94, b: 0.96, a: 0.16 },
            text_primary: rgb(0xeceff4),
            text_muted: rgb(0x9aa7bd),
            accent: rgb(0x88c0d0),
            on_accent: rgb(0x242933),
            success: rgb(0xa3be8c),
            warning: rgb(0xebcb8b),
            danger: rgb(0xbf616a),
            hover_rgb: (1.0, 1.0, 1.0),
            likes_grad: (rgb(0x4c6f89), rgb(0x2f3b4a)),
        },
        ThemeMode::GruvboxDark => ThemePalette {
            is_light: false,
            bg_base: rgb(0x1d2021),
            bg_top_tint: rgb(0x322922),
            bg_sidebar: rgb(0x222322),
            bg_island: rgb(0x282828),
            bg_surface: rgb(0x32302f),
            bg_elevated: rgb(0x3c3836),
            bg_dock: rgb(0x262423),
            border_subtle: Color { r: 0.92, g: 0.86, b: 0.70, a: 0.09 },
            border_strong: Color { r: 0.92, g: 0.86, b: 0.70, a: 0.18 },
            text_primary: rgb(0xebdbb2),
            text_muted: rgb(0xa89984),
            accent: rgb(0xfe8019),
            on_accent: rgb(0x1d2021),
            success: rgb(0xb8bb26),
            warning: rgb(0xfabd2f),
            danger: rgb(0xfb4934),
            hover_rgb: (1.0, 1.0, 1.0),
            likes_grad: (rgb(0x9c4d14), rgb(0x3b2618)),
        },
        ThemeMode::RosePine => ThemePalette {
            is_light: false,
            bg_base: rgb(0x191724),
            bg_top_tint: rgb(0x2b2438),
            bg_sidebar: rgb(0x1c1a29),
            bg_island: rgb(0x1f1d2e),
            bg_surface: rgb(0x26233a),
            bg_elevated: rgb(0x393552),
            bg_dock: rgb(0x1f1d2e),
            border_subtle: Color { r: 0.88, g: 0.87, b: 0.96, a: 0.08 },
            border_strong: Color { r: 0.88, g: 0.87, b: 0.96, a: 0.16 },
            text_primary: rgb(0xe0def4),
            text_muted: rgb(0x908caa),
            accent: rgb(0xebbcba),
            on_accent: rgb(0x191724),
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

pub fn palette_of(theme: &Theme) -> ThemePalette {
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

/// Calm top-to-bottom ambient gradient shell (subtle top tint fading into base).
pub fn obsidian_shell_window(mode: ThemeMode, is_maximized: bool) -> container::Style {
    let p = palette(mode);
    let grad = Linear::new(Radians(std::f32::consts::PI))
        .add_stop(0.0, p.bg_top_tint)
        .add_stop(0.32, p.bg_base)
        .add_stop(1.0, p.bg_base);
    container::Style {
        background: Some(Background::Gradient(Gradient::Linear(grad))),
        border: Border {
            color: p.border_subtle,
            width: if is_maximized { 0.0 } else { 1.0 },
            radius: 0.0.into(),
        },
        text_color: Some(p.text_primary),
        ..Default::default()
    }
}

pub fn floating_island(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    container::Style {
        background: Some(p.bg_island.into()),
        border: Border {
            color: p.border_subtle,
            width: 1.0,
            radius: 16.0.into(),
        },
        text_color: Some(p.text_primary),
        ..Default::default()
    }
}

pub fn floating_dock(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    container::Style {
        background: Some(p.bg_dock.into()),
        border: Border {
            color: p.border_strong,
            width: 1.0,
            radius: 18.0.into(),
        },
        shadow: Shadow::default(),
        text_color: Some(p.text_primary),
        ..Default::default()
    }
}

pub fn likes_cover_art(mode: ThemeMode) -> container::Style {
    let p = palette(mode);
    let (c1, c2) = p.likes_grad;
    let grad = Linear::new(Radians(std::f32::consts::PI * 0.75))
        .add_stop(0.0, c1)
        .add_stop(1.0, c2);
    container::Style {
        background: Some(Background::Gradient(Gradient::Linear(grad))),
        border: Border {
            color: p.border_subtle,
            width: 1.0,
            radius: 12.0.into(),
        },
        text_color: Some(p.text_primary),
        ..Default::default()
    }
}

pub fn hairline_divider(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    container::Style {
        background: Some(p.overlay(0.08).into()),
        ..Default::default()
    }
}

pub fn panel_sidebar(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    container::Style {
        background: Some(p.bg_sidebar.into()),
        text_color: Some(p.text_primary),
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

pub fn card_surface(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    container::Style {
        background: Some(p.bg_island.into()),
        border: Border {
            color: p.border_subtle,
            width: 1.0,
            radius: 12.0.into(),
        },
        text_color: Some(p.text_primary),
        ..Default::default()
    }
}

pub fn badge_style(color: Color) -> container::Style {
    container::Style {
        background: Some(Color { a: 0.14, ..color }.into()),
        border: Border {
            color: Color { a: 0.32, ..color },
            width: 1.0,
            radius: 6.0.into(),
        },
        text_color: Some(color),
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

pub fn btn_pill_subtle(theme: &Theme, status: button::Status) -> button::Style {
    let p = palette_of(theme);
    let (bg, border_color) = match status {
        button::Status::Hovered => (p.overlay(0.11), p.border_strong),
        button::Status::Pressed => (p.overlay(0.16), p.border_strong),
        _ => (p.overlay(0.05), p.border_subtle),
    };
    button::Style {
        background: Some(bg.into()),
        text_color: p.text_primary,
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 999.0.into(),
        },
        ..Default::default()
    }
}

pub fn btn_subtle(theme: &Theme, status: button::Status) -> button::Style {
    let p = palette_of(theme);
    let (bg, border_color) = match status {
        button::Status::Hovered => (p.overlay(0.11), p.border_strong),
        button::Status::Pressed => (p.overlay(0.16), p.border_strong),
        _ => (p.overlay(0.05), p.border_subtle),
    };
    button::Style {
        background: Some(bg.into()),
        text_color: p.text_primary,
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 8.0.into(),
        },
        ..Default::default()
    }
}

pub fn btn_nav(theme: &Theme, active: bool, status: button::Status) -> button::Style {
    let p = palette_of(theme);
    let (bg, border_color, border_w, text_color) = if active {
        match status {
            button::Status::Hovered => (p.overlay(0.13), p.overlay(0.08), 1.0, p.text_primary),
            button::Status::Pressed => (p.overlay(0.17), p.overlay(0.10), 1.0, p.text_primary),
            _ => (p.overlay(0.09), Color::TRANSPARENT, 0.0, p.text_primary),
        }
    } else {
        match status {
            button::Status::Hovered => (p.overlay(0.08), Color::TRANSPARENT, 0.0, p.text_primary),
            button::Status::Pressed => (p.overlay(0.12), Color::TRANSPARENT, 0.0, p.text_primary),
            _ => (Color::TRANSPARENT, Color::TRANSPARENT, 0.0, p.text_muted),
        }
    };
    button::Style {
        background: Some(bg.into()),
        text_color,
        border: Border {
            color: border_color,
            width: border_w,
            radius: 8.0.into(),
        },
        ..Default::default()
    }
}

pub fn btn_ghost(theme: &Theme, active: bool, status: button::Status) -> button::Style {
    let p = palette_of(theme);
    let (bg, border_color, border_w, text_color) = if active {
        match status {
            button::Status::Hovered => (
                Color { a: 0.24, ..p.accent },
                Color { a: 0.42, ..p.accent },
                1.0,
                p.accent,
            ),
            button::Status::Pressed => (
                Color { a: 0.30, ..p.accent },
                Color { a: 0.50, ..p.accent },
                1.0,
                p.accent,
            ),
            _ => (
                Color { a: 0.15, ..p.accent },
                Color { a: 0.24, ..p.accent },
                1.0,
                p.accent,
            ),
        }
    } else {
        match status {
            button::Status::Hovered => (p.overlay(0.10), p.overlay(0.08), 1.0, p.text_primary),
            button::Status::Pressed => (p.overlay(0.15), p.overlay(0.14), 1.0, p.text_primary),
            _ => (Color::TRANSPARENT, Color::TRANSPARENT, 0.0, p.text_primary),
        }
    };
    button::Style {
        background: Some(bg.into()),
        text_color,
        border: Border {
            color: border_color,
            width: border_w,
            radius: 8.0.into(),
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
    container::Style {
        background: Some(p.overlay(0.05).into()),
        border: Border {
            color: p.border_subtle,
            width: 1.0,
            radius: 20.0.into(),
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
            radius: 8.0.into(),
        },
        text_color: Some(p.text_muted),
        ..Default::default()
    }
}

pub fn slider_style(theme: &Theme, status: slider::Status) -> slider::Style {
    let p = palette_of(theme);
    let (handle_r, handle_bg) = match status {
        slider::Status::Dragged => (6.5, p.text_primary),
        slider::Status::Hovered => (6.5, p.accent),
        slider::Status::Active => (5.5, p.accent),
    };
    slider::Style {
        rail: slider::Rail {
            backgrounds: (p.accent.into(), p.bg_elevated.into()),
            width: 3.5,
            border: Border {
                radius: 2.0.into(),
                ..Default::default()
            },
        },
        handle: slider::Handle {
            shape: slider::HandleShape::Circle { radius: handle_r },
            background: handle_bg.into(),
            border_width: 1.5,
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
        match status {
            button::Status::Hovered => p.overlay(0.16),
            button::Status::Pressed => p.overlay(0.22),
            _ => p.overlay(0.10),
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
            radius: 6.0.into(),
        },
        shadow: Shadow::default(),
        text_color: Some(p.text_primary),
        ..Default::default()
    }
}

pub fn btn_track_row(theme: &Theme, is_playing: bool, status: button::Status) -> button::Style {
    let p = palette_of(theme);
    let bg = if is_playing {
        match status {
            button::Status::Hovered => Color { a: 0.19, ..p.accent },
            button::Status::Pressed => Color { a: 0.25, ..p.accent },
            _ => Color { a: 0.12, ..p.accent },
        }
    } else {
        match status {
            button::Status::Hovered => p.overlay(0.08),
            button::Status::Pressed => p.overlay(0.13),
            _ => Color::TRANSPARENT,
        }
    };
    button::Style {
        background: Some(bg.into()),
        text_color: p.text_primary,
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 10.0.into(),
        },
        shadow: Shadow::default(),
        ..Default::default()
    }
}

pub fn btn_danger(theme: &Theme, status: button::Status) -> button::Style {
    let p = palette_of(theme);
    let (bg, border_color, text_color) = match status {
        button::Status::Hovered => (p.danger, p.danger, p.on_accent),
        button::Status::Pressed => (darken(p.danger, 0.15), darken(p.danger, 0.15), p.on_accent),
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
            radius: 10.0.into(),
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
                radius: 7.0.into(),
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
                radius: 7.0.into(),
            },
            shadow: Shadow::default(),
            ..Default::default()
        }
    }
}

pub fn settings_group(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    container::Style {
        background: Some(p.overlay(0.025).into()),
        border: Border {
            color: p.border_subtle,
            width: 1.0,
            radius: 14.0.into(),
        },
        text_color: Some(p.text_primary),
        shadow: Shadow::default(),
        ..Default::default()
    }
}

pub fn kbd_pill(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    container::Style {
        background: Some(p.bg_surface.into()),
        border: Border {
            color: p.border_strong,
            width: 1.0,
            radius: 6.0.into(),
        },
        text_color: Some(p.text_primary),
        shadow: Shadow::default(),
        ..Default::default()
    }
}

pub fn toggler_style(theme: &Theme, status: toggler::Status) -> toggler::Style {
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
        background: background.into(),
        background_border_width: border_w,
        background_border_color: border_color,
        foreground: foreground.into(),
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
        background: p.bg_elevated.into(),
        border: Border {
            color: p.border_strong,
            width: 1.0,
            radius: 10.0.into(),
        },
        text_color: p.text_primary,
        selected_text_color: p.text_primary,
        selected_background: Color { a: 0.20, ..p.accent }.into(),
        shadow: Shadow::default(),
    }
}

pub fn eq_graph_surface(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    container::Style {
        background: Some(p.bg_base.into()),
        border: Border {
            color: p.border_subtle,
            width: 1.0,
            radius: 10.0.into(),
        },
        shadow: Shadow::default(),
        ..Default::default()
    }
}

pub fn queue_now_playing_card(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    container::Style {
        background: Some(p.overlay(0.04).into()),
        border: Border {
            color: Color { a: 0.24, ..p.accent },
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
    let border_color = match status {
        text_input::Status::Focused { .. } => Color { a: 0.55, ..p.accent },
        text_input::Status::Hovered => p.border_strong,
        _ => Color::TRANSPARENT,
    };
    text_input::Style {
        background: p.overlay(0.045).into(),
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

pub fn metadata_chip(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    container::Style {
        background: Some(p.overlay(0.05).into()),
        border: Border {
            color: p.border_subtle,
            width: 1.0,
            radius: 999.0.into(),
        },
        text_color: Some(p.text_muted),
        shadow: Shadow::default(),
        ..Default::default()
    }
}

pub fn context_menu_surface(theme: &Theme) -> container::Style {
    let p = palette_of(theme);
    container::Style {
        background: Some(p.bg_elevated.into()),
        border: Border {
            color: p.border_strong,
            width: 1.0,
            radius: 10.0.into(),
        },
        text_color: Some(p.text_primary),
        shadow: Shadow::default(),
        ..Default::default()
    }
}

pub fn btn_context_menu_item(
    theme: &Theme,
    danger: bool,
    status: button::Status,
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
        background: Some(bg.into()),
        text_color,
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 7.0.into(),
        },
        shadow: Shadow::default(),
        ..Default::default()
    }
}
