use iced::theme::Palette;
use iced::widget::{button, container, scrollable, slider, text_input};
use iced::{Border, Color, Shadow, Theme};
use sc_model::ThemeMode;

pub const BG_BASE: Color = Color::from_rgb(0x09 as f32 / 255.0, 0x0a as f32 / 255.0, 0x0c as f32 / 255.0);
pub const BG_SIDEBAR: Color = Color::from_rgb(0x0d as f32 / 255.0, 0x0f as f32 / 255.0, 0x14 as f32 / 255.0);
pub const BG_SURFACE: Color = Color::from_rgb(0x13 as f32 / 255.0, 0x16 as f32 / 255.0, 0x1e as f32 / 255.0);
pub const BG_ELEVATED: Color = Color::from_rgb(0x1c as f32 / 255.0, 0x20 as f32 / 255.0, 0x2c as f32 / 255.0);
pub const BORDER_SUBTLE: Color = Color::from_rgb(0x25 as f32 / 255.0, 0x2b as f32 / 255.0, 0x39 as f32 / 255.0);
pub const BORDER_STRONG: Color = Color::from_rgb(0x34 as f32 / 255.0, 0x3d as f32 / 255.0, 0x52 as f32 / 255.0);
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

pub fn active_bar_style(color: Color) -> container::Style {
    container::Style {
        background: Some(color.into()),
        border: Border {
            radius: 2.0.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

pub fn artwork_placeholder(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(BG_ELEVATED.into()),
        border: Border {
            color: BORDER_SUBTLE,
            width: 1.0,
            radius: 6.0.into(),
        },
        text_color: Some(TEXT_MUTED),
        ..Default::default()
    }
}

pub fn slider_style(theme: &Theme, status: slider::Status) -> slider::Style {
    let accent = theme.palette().primary;
    let (handle_r, handle_bg) = match status {
        slider::Status::Dragged => (7.0, TEXT_PRIMARY),
        slider::Status::Hovered => (7.0, accent),
        slider::Status::Active => (6.0, accent),
    };
    slider::Style {
        rail: slider::Rail {
            backgrounds: (accent.into(), BG_ELEVATED.into()),
            width: 4.0,
            border: Border {
                radius: 2.0.into(),
                ..Default::default()
            },
        },
        handle: slider::Handle {
            shape: slider::HandleShape::Circle { radius: handle_r },
            background: handle_bg.into(),
            border_width: 1.5,
            border_color: BG_BASE,
        },
    }
}

pub fn scrollable_style(theme: &Theme, status: scrollable::Status) -> scrollable::Style {
    let accent = theme.palette().primary;
    let scroller_color = match status {
        scrollable::Status::Dragged {
            is_vertical_scrollbar_dragged: true,
            ..
        }
        | scrollable::Status::Dragged {
            is_horizontal_scrollbar_dragged: true,
            ..
        } => accent,
        scrollable::Status::Hovered {
            is_vertical_scrollbar_hovered: true,
            ..
        }
        | scrollable::Status::Hovered {
            is_horizontal_scrollbar_hovered: true,
            ..
        } => TEXT_MUTED,
        _ => BORDER_STRONG,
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
            background: BG_ELEVATED.into(),
            border: Border {
                color: BORDER_STRONG,
                width: 1.0,
                radius: 6.0.into(),
            },
            shadow: Shadow::default(),
            icon: TEXT_PRIMARY,
        },
    }
}
