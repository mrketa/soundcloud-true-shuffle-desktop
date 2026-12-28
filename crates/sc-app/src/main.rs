mod app;
mod artwork;
mod theme;
mod waveform;

use iced::{Size, window};

use crate::app::App;

fn main() -> iced::Result {
    iced::application(App::boot, App::update, App::view)
        .title(App::title)
        .theme(App::theme)
        .subscription(App::subscription)
        .window(window::Settings {
            size: Size::new(1260.0, 820.0),
            min_size: Some(Size::new(920.0, 620.0)),
            ..Default::default()
        })
        .run()
}
