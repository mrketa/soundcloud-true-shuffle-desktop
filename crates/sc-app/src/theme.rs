use iced::theme::Palette;
use iced::widget::{button, container, text_input};
use iced::{Border, Color, Theme};
use sc_model::ThemeMode;

pub const BG_BASE: Color = Color::from_rgb(0x09 as f32 / 255.0, 0x0a as f32 / 255.0, 0x0c as f32 / 255.0);
pub const BG_SIDEBAR: Color = Color::from_rgb(0x0e as f32 / 255.0, 0x10 as f32 / 255.0, 0x15 as f32 / 255.0);
pub const BG_SURFACE: Color = Color::from_rgb(0x13 as f32 / 255.0, 0x16 as f32 / 255.0, 0x1d as f32 / 255.0);
pub const BG_ELEVATED: Color = Color::from_rgb(0x1b as f32 / 255.0, 0x1f as f32 / 255.0, 0x2a as f32 / 255.0);
pub const BORDER_SUBTLE: Color = Color::from_rgb(0x24 as f32 / 255.0, 0x29 as f32 / 255.0, 0x36 as f32 / 255.0);
pub const TEXT_PRIMARY: Color = Color::from_rgb(0xee as f32 / 255.0, 0xf1 as f32 / 255.0, 0xf8 as f32 / 255.0);
pub const TEXT_MUTED: Color = Color::from_rgb(0x8e as f32 / 255.0, 0x96 as f32 / 255.0, 0xaa as f32 / 255.0);
pub const ACCENT_TRUE_SHUFFLE: Color = Color::from_rgb(0xae as f32 / 255.0, 0xba as f32 / 255.0, 0xf3 as f32 / 255.0);
pub const ACCENT_SC_ORANGE: Color = Color::from_rgb(0xff as f32 / 255.0, 0x55 as f32 / 255.0, 0x00 as f32 / 255.0);
pub const COLOR_SUCCESS: Color = Color::from_rgb(0x6e as f32 / 255.0, 0xe7 as f32 / 255.0, 0xb7 as f32 / 255.0);
pub const COLOR_WARNING: Color = Color::from_rgb(0xfb as f32 / 255.0, 0xbf as f32 / 255.0, 0x24 as f32 / 255.0);
pub const COLOR_DANGER: Color = Color::from_rgb(0xf8 as f32 / 255.0, 0x71 as f32 / 255.0, 0x71 as f32 / 255.0);

pub fn accent_color(mode: ThemeMode) -> Color {
    match mode {
        ThemeMode::TrueShuffleDark => ACCENT_TRUE_SHUFFLE,
        ThemeMode::SoundCloudOrange => ACCENT_SC_ORANGE,
    }
}

pub fn build_theme(mode: ThemeMode) -> Theme {
    let primary = accent_color(mode);
    let name = match mode {
        ThemeMode::TrueShuffleDark => "True Shuffle Dark",
        ThemeMode::SoundCloudOrange => "SoundCloud Orange",
    };
    Theme::custom(
        name.to_string(),
        Palette {
            background: BG_BASE,
            text: TEXT_PRIMARY,
            primary,
            success: COLOR_SUCCESS,
            warning: COLOR_WARNING,
            danger: COLOR_DANGER,
        },
    )
}

pub fn panel_sidebar(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(BG_SIDEBAR.into()),
        border: Border {
            color: BORDER_SUBTLE,
            width: 1.0,
            radius: 0.0.into(),
        },
        text_color: Some(TEXT_PRIMARY),
        ..Default::default()
    }
}

pub fn panel_main(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(BG_BASE.into()),
        text_color: Some(TEXT_PRIMARY),
        ..Default::default()
    }
}

pub fn panel_player_bar(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(BG_SIDEBAR.into()),
        border: Border {
            color: BORDER_SUBTLE,
            width: 1.0,
            radius: 0.0.into(),
        },
        text_color: Some(TEXT_PRIMARY),
        ..Default::default()
    }
}

pub fn card_surface(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(BG_SURFACE.into()),
        border: Border {
            color: BORDER_SUBTLE,
            width: 1.0,
            radius: 8.0.into(),
        },
        text_color: Some(TEXT_PRIMARY),
        ..Default::default()
    }
}

pub fn row_style(is_playing: bool, theme: &Theme) -> container::Style {
    let accent = theme.palette().primary;
    let bg = if is_playing {
        Color { a: 0.14, ..accent }
    } else {
        Color::TRANSPARENT
    };
    container::Style {
        background: Some(bg.into()),
        border: Border {
            color: if is_playing {
                Color { a: 0.35, ..accent }
            } else {
                Color::TRANSPARENT
            },
            width: 1.0,
            radius: 6.0.into(),
        },
        text_color: Some(TEXT_PRIMARY),
        ..Default::default()
    }
}

pub fn badge_style(color: Color) -> container::Style {
    container::Style {
        background: Some(Color { a: 0.18, ..color }.into()),
        border: Border {
            color: Color { a: 0.45, ..color },
            width: 1.0,
            radius: 4.0.into(),
        },
        text_color: Some(color),
        ..Default::default()
    }
}

pub fn btn_accent(theme: &Theme, status: button::Status) -> button::Style {
    let accent = theme.palette().primary;
    let base_bg = match status {
        button::Status::Hovered => Color { a: 0.9, ..accent },
        button::Status::Pressed => Color { a: 0.78, ..accent },
        button::Status::Disabled => BG_ELEVATED,
        button::Status::Active => accent,
    };
    button::Style {
        background: Some(base_bg.into()),
        text_color: if matches!(status, button::Status::Disabled) {
            TEXT_MUTED
        } else {
            BG_BASE
        },
        border: Border {
            radius: 6.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub fn btn_subtle(theme: &Theme, status: button::Status) -> button::Style {
    let _ = theme;
    let bg = match status {
        button::Status::Hovered => BG_ELEVATED,
        button::Status::Pressed => BORDER_SUBTLE,
        _ => BG_SURFACE,
    };
    button::Style {
        background: Some(bg.into()),
        text_color: TEXT_PRIMARY,
        border: Border {
            color: BORDER_SUBTLE,
            width: 1.0,
            radius: 6.0.into(),
        },
        ..Default::default()
    }
}

pub fn btn_ghost(theme: &Theme, active: bool, status: button::Status) -> button::Style {
    let accent = theme.palette().primary;
    let bg = if active {
        Color { a: 0.18, ..accent }
    } else {
        match status {
            button::Status::Hovered => BG_ELEVATED,
            button::Status::Pressed => BORDER_SUBTLE,
            _ => Color::TRANSPARENT,
        }
    };
    button::Style {
        background: Some(bg.into()),
        text_color: if active { accent } else { TEXT_PRIMARY },
        border: Border {
            color: if active {
                Color { a: 0.35, ..accent }
            } else {
                Color::TRANSPARENT
            },
            width: 1.0,
            radius: 6.0.into(),
        },
        ..Default::default()
    }
}

pub fn input_dark(theme: &Theme, status: text_input::Status) -> text_input::Style {
    let accent = theme.palette().primary;
    let border_color = match status {
        text_input::Status::Focused { .. } => accent,
        text_input::Status::Hovered => TEXT_MUTED,
        _ => BORDER_SUBTLE,
    };
    text_input::Style {
        background: BG_SURFACE.into(),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 6.0.into(),
        },
        icon: TEXT_MUTED,
        placeholder: TEXT_MUTED,
        value: TEXT_PRIMARY,
        selection: Color { a: 0.35, ..accent },
    }
}
