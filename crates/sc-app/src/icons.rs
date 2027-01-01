use std::cell::Cell;
use std::sync::OnceLock;

use iced::mouse;
use iced::widget::canvas::{Cache, Frame, Geometry, LineCap, Path, Program, Stroke};
use iced::widget::image;
use iced::{Color, Point, Rectangle, Renderer, Size, Theme};

fn color_key(c: Color) -> u32 {
    let r = (c.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (c.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (c.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    let a = (c.a.clamp(0.0, 1.0) * 255.0).round() as u32;
    (r << 24) | (g << 16) | (b << 8) | a
}

pub struct IconCacheState {
    cache: Cache,
    last_key: Cell<(u8, u32, u32, u32)>,
}

impl Default for IconCacheState {
    fn default() -> Self {
        Self {
            cache: Cache::new(),
            last_key: Cell::new((u8::MAX, 0, 0, 0)),
        }
    }
}

/// Cached embedded 128×128 RGBA handle for Concept B — Waveform Cloud.
pub fn brand_logo_handle() -> image::Handle {
    static HANDLE: OnceLock<image::Handle> = OnceLock::new();
    HANDLE
        .get_or_init(|| image::Handle::from_bytes(include_bytes!("../assets/logo.png").as_slice()))
        .clone()
}

/// Animated 3-bar equalizer indicator for the currently playing track row.
pub struct PlayingBarsIcon {
    pub color: Color,
    pub phase: u64,
}

impl<M> Program<M> for PlayingBarsIcon {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let w = bounds.width;
        let h = bounds.height;
        let bar_w = 2.2_f32;
        let gap = 2.0_f32;
        let total_w = bar_w * 3.0 + gap * 2.0;
        let start_x = (w - total_w) * 0.5;
        let offsets = [0.0_f32, 2.1_f32, 4.2_f32];
        let base_y = h * 0.90;

        for (i, off) in offsets.iter().enumerate() {
            let norm = ((self.phase as f32 * 0.85 + off).sin() * 0.5 + 0.5).clamp(0.0, 1.0);
            let frac = 0.26 + norm * 0.66;
            let bar_h = (h * frac).max(bar_w);
            let x = start_x + i as f32 * (bar_w + gap);
            let y = (base_y - bar_h).max(0.0);
            frame.fill(
                &Path::rounded_rectangle(
                    Point::new(x, y),
                    Size::new(bar_w, bar_h),
                    (bar_w * 0.5).into(),
                ),
                self.color,
            );
        }

        vec![frame.into_geometry()]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconKind {
    Play,
    Pause,
    Prev,
    Next,
    Shuffle,
    Repeat,
    RepeatOne,
    Heart,
}

/// Lightweight vector icon canvas used exclusively on static chrome (player dock / mini-player).
pub struct TransportIcon {
    pub kind: IconKind,
    pub color: Color,
}

impl<M> Program<M> for TransportIcon {
    type State = IconCacheState;

    fn draw(
        &self,
        state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let key = (
            self.kind as u8,
            color_key(self.color),
            bounds.width.to_bits(),
            bounds.height.to_bits(),
        );
        if state.last_key.get() != key {
            state.cache.clear();
            state.last_key.set(key);
        }
        let geom = state.cache.draw(renderer, bounds.size(), |frame| {
            let w = bounds.width;
            let h = bounds.height;
            let cx = w * 0.5;
            let cy = h * 0.5;
            let s = w.min(h);
            let stroke = Stroke::default().with_color(self.color).with_width(1.5);

        match self.kind {
            IconKind::Play => {
                let p = Path::new(|b| {
                    b.move_to(Point::new(cx - s * 0.24, cy - s * 0.36));
                    b.line_to(Point::new(cx + s * 0.38, cy));
                    b.line_to(Point::new(cx - s * 0.24, cy + s * 0.36));
                    b.close();
                });
                frame.fill(&p, self.color);
            }
            IconKind::Pause => {
                let bw = (s * 0.2).max(2.0);
                let bh = (s * 0.66).max(6.0);
                let gap = (s * 0.16).max(2.0);
                frame.fill(
                    &Path::rectangle(Point::new(cx - gap * 0.5 - bw, cy - bh * 0.5), Size::new(bw, bh)),
                    self.color,
                );
                frame.fill(
                    &Path::rectangle(Point::new(cx + gap * 0.5, cy - bh * 0.5), Size::new(bw, bh)),
                    self.color,
                );
            }
            IconKind::Prev => {
                let bar_w = (s * 0.14).max(1.8);
                let bh = s * 0.62;
                frame.fill(
                    &Path::rectangle(Point::new(cx - s * 0.36, cy - bh * 0.5), Size::new(bar_w, bh)),
                    self.color,
                );
                let p = Path::new(|b| {
                    b.move_to(Point::new(cx + s * 0.34, cy - s * 0.32));
                    b.line_to(Point::new(cx - s * 0.18, cy));
                    b.line_to(Point::new(cx + s * 0.34, cy + s * 0.32));
                    b.close();
                });
                frame.fill(&p, self.color);
            }
            IconKind::Next => {
                let bar_w = (s * 0.14).max(1.8);
                let bh = s * 0.62;
                frame.fill(
                    &Path::rectangle(Point::new(cx + s * 0.36 - bar_w, cy - bh * 0.5), Size::new(bar_w, bh)),
                    self.color,
                );
                let p = Path::new(|b| {
                    b.move_to(Point::new(cx - s * 0.34, cy - s * 0.32));
                    b.line_to(Point::new(cx + s * 0.18, cy));
                    b.line_to(Point::new(cx - s * 0.34, cy + s * 0.32));
                    b.close();
                });
                frame.fill(&p, self.color);
            }
            IconKind::Shuffle => {
                let l = cx - s * 0.38;
                let r = cx + s * 0.38;
                let t = cy - s * 0.24;
                let b_y = cy + s * 0.24;
                let p1 = Path::new(|p| {
                    p.move_to(Point::new(l, t));
                    p.line_to(Point::new(cx - s * 0.08, t));
                    p.line_to(Point::new(cx + s * 0.12, b_y));
                    p.line_to(Point::new(r, b_y));
                });
                let p2 = Path::new(|p| {
                    p.move_to(Point::new(l, b_y));
                    p.line_to(Point::new(cx - s * 0.08, b_y));
                    p.line_to(Point::new(cx + s * 0.12, t));
                    p.line_to(Point::new(r, t));
                });
                frame.stroke(&p1, stroke);
                frame.stroke(&p2, stroke);
                frame.stroke(
                    &Path::line(Point::new(r - s * 0.15, t - s * 0.12), Point::new(r, t)),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(r - s * 0.15, t + s * 0.12), Point::new(r, t)),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(r - s * 0.15, b_y - s * 0.12), Point::new(r, b_y)),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(r - s * 0.15, b_y + s * 0.12), Point::new(r, b_y)),
                    stroke,
                );
            }
            IconKind::Heart => {
                let p = Path::new(|b| {
                    b.move_to(Point::new(cx, cy + s * 0.34));
                    b.bezier_curve_to(
                        Point::new(cx - s * 0.46, cy + s * 0.04),
                        Point::new(cx - s * 0.42, cy - s * 0.38),
                        Point::new(cx, cy - s * 0.14),
                    );
                    b.bezier_curve_to(
                        Point::new(cx + s * 0.42, cy - s * 0.38),
                        Point::new(cx + s * 0.46, cy + s * 0.04),
                        Point::new(cx, cy + s * 0.34),
                    );
                });
                frame.stroke(&p, stroke);
            }
            IconKind::Repeat | IconKind::RepeatOne => {
                let l = cx - s * 0.34;
                let r = cx + s * 0.34;
                let t = cy - s * 0.24;
                let b_y = cy + s * 0.24;
                let top_path = Path::new(|p| {
                    p.move_to(Point::new(l, cy - s * 0.02));
                    p.line_to(Point::new(l, t + s * 0.08));
                    p.quadratic_curve_to(Point::new(l, t), Point::new(l + s * 0.10, t));
                    p.line_to(Point::new(r, t));
                });
                let bot_path = Path::new(|p| {
                    p.move_to(Point::new(r, cy + s * 0.02));
                    p.line_to(Point::new(r, b_y - s * 0.08));
                    p.quadratic_curve_to(Point::new(r, b_y), Point::new(r - s * 0.10, b_y));
                    p.line_to(Point::new(l, b_y));
                });
                frame.stroke(&top_path, stroke.with_line_cap(LineCap::Round));
                frame.stroke(&bot_path, stroke.with_line_cap(LineCap::Round));
                // Arrowheads
                frame.stroke(
                    &Path::line(Point::new(r - s * 0.14, t - s * 0.11), Point::new(r, t)),
                    stroke.with_line_cap(LineCap::Round),
                );
                frame.stroke(
                    &Path::line(Point::new(r - s * 0.14, t + s * 0.11), Point::new(r, t)),
                    stroke.with_line_cap(LineCap::Round),
                );
                frame.stroke(
                    &Path::line(Point::new(l + s * 0.14, b_y - s * 0.11), Point::new(l, b_y)),
                    stroke.with_line_cap(LineCap::Round),
                );
                frame.stroke(
                    &Path::line(Point::new(l + s * 0.14, b_y + s * 0.11), Point::new(l, b_y)),
                    stroke.with_line_cap(LineCap::Round),
                );
                if matches!(self.kind, IconKind::RepeatOne) {
                    let one_stroke = Stroke::default()
                        .with_color(self.color)
                        .with_width(1.35)
                        .with_line_cap(LineCap::Round);
                    frame.stroke(
                        &Path::line(
                            Point::new(cx, cy - s * 0.13),
                            Point::new(cx, cy + s * 0.13),
                        ),
                        one_stroke,
                    );
                    frame.stroke(
                        &Path::line(
                            Point::new(cx - s * 0.06, cy - s * 0.08),
                            Point::new(cx, cy - s * 0.13),
                        ),
                        one_stroke,
                    );
                }
            }
        }
        });

        vec![geom]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavIconKind {
    Studio,
    Stats,
    Settings,
    Search,
    Queue,
    Mini,
    Home,
    Lyrics,
}

/// Clean hairline stroke navigation icons for static chrome (never used in virtualized rows).
pub struct NavIcon {
    pub kind: NavIconKind,
    pub color: Color,
}

impl<M> Program<M> for NavIcon {
    type State = IconCacheState;

    fn draw(
        &self,
        state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let key = (
            self.kind as u8,
            color_key(self.color),
            bounds.width.to_bits(),
            bounds.height.to_bits(),
        );
        if state.last_key.get() != key {
            state.cache.clear();
            state.last_key.set(key);
        }
        let geom = state.cache.draw(renderer, bounds.size(), |frame| {
            let cx = bounds.width * 0.5;
            let cy = bounds.height * 0.5;
            let s = bounds.width.min(bounds.height);
            let stroke = Stroke::default().with_color(self.color).with_width(1.45);

        match self.kind {
            NavIconKind::Studio => {
                let x1 = cx - s * 0.26;
                let x2 = cx;
                let x3 = cx + s * 0.26;
                let top = cy - s * 0.32;
                let bot = cy + s * 0.32;
                frame.stroke(&Path::line(Point::new(x1, top), Point::new(x1, bot)), stroke);
                frame.stroke(&Path::line(Point::new(x2, top), Point::new(x2, bot)), stroke);
                frame.stroke(&Path::line(Point::new(x3, top), Point::new(x3, bot)), stroke);
                frame.fill(&Path::circle(Point::new(x1, cy + s * 0.1), s * 0.1), self.color);
                frame.fill(&Path::circle(Point::new(x2, cy - s * 0.12), s * 0.1), self.color);
                frame.fill(&Path::circle(Point::new(x3, cy + s * 0.04), s * 0.1), self.color);
            }
            NavIconKind::Stats => {
                let bot = cy + s * 0.32;
                frame.stroke(
                    &Path::line(Point::new(cx - s * 0.28, bot), Point::new(cx - s * 0.28, cy + s * 0.02)),
                    Stroke::default().with_color(self.color).with_width(1.8),
                );
                frame.stroke(
                    &Path::line(Point::new(cx, bot), Point::new(cx, cy - s * 0.30)),
                    Stroke::default().with_color(self.color).with_width(1.8),
                );
                frame.stroke(
                    &Path::line(Point::new(cx + s * 0.28, bot), Point::new(cx + s * 0.28, cy - s * 0.12)),
                    Stroke::default().with_color(self.color).with_width(1.8),
                );
            }
            NavIconKind::Settings => {
                frame.stroke(&Path::circle(Point::new(cx, cy), s * 0.16), stroke);
                for i in 0..6 {
                    let a = i as f32 * std::f32::consts::TAU / 6.0;
                    let r1 = s * 0.24;
                    let r2 = s * 0.38;
                    frame.stroke(
                        &Path::line(
                            Point::new(cx + a.cos() * r1, cy + a.sin() * r1),
                            Point::new(cx + a.cos() * r2, cy + a.sin() * r2),
                        ),
                        stroke,
                    );
                }
            }
            NavIconKind::Search => {
                let sc = Point::new(cx - s * 0.06, cy - s * 0.06);
                frame.stroke(&Path::circle(sc, s * 0.24), stroke);
                frame.stroke(
                    &Path::line(
                        Point::new(sc.x + s * 0.17, sc.y + s * 0.17),
                        Point::new(cx + s * 0.34, cy + s * 0.34),
                    ),
                    stroke,
                );
            }
            NavIconKind::Queue => {
                let l = cx - s * 0.34;
                let r = cx + s * 0.34;
                frame.stroke(
                    &Path::line(Point::new(l, cy - s * 0.24), Point::new(r, cy - s * 0.24)),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(l, cy), Point::new(r, cy)),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(l, cy + s * 0.24), Point::new(r, cy + s * 0.24)),
                    stroke,
                );
            }
            NavIconKind::Mini => {
                frame.stroke(
                    &Path::rectangle(
                        Point::new(cx - s * 0.36, cy - s * 0.26),
                        Size::new(s * 0.72, s * 0.52),
                    ),
                    stroke,
                );
                frame.fill(
                    &Path::rectangle(
                        Point::new(cx + s * 0.04, cy + s * 0.02),
                        Size::new(s * 0.24, s * 0.18),
                    ),
                    self.color,
                );
            }
            NavIconKind::Home => {
                let roof = Path::new(|b| {
                    b.move_to(Point::new(cx - s * 0.36, cy - s * 0.02));
                    b.line_to(Point::new(cx, cy - s * 0.34));
                    b.line_to(Point::new(cx + s * 0.36, cy - s * 0.02));
                });
                frame.stroke(&roof, stroke.with_line_cap(LineCap::Round));
                let walls = Path::new(|b| {
                    b.move_to(Point::new(cx - s * 0.26, cy + s * 0.02));
                    b.line_to(Point::new(cx - s * 0.26, cy + s * 0.34));
                    b.line_to(Point::new(cx - s * 0.09, cy + s * 0.34));
                    b.line_to(Point::new(cx - s * 0.09, cy + s * 0.14));
                    b.line_to(Point::new(cx + s * 0.09, cy + s * 0.14));
                    b.line_to(Point::new(cx + s * 0.09, cy + s * 0.34));
                    b.line_to(Point::new(cx + s * 0.26, cy + s * 0.34));
                    b.line_to(Point::new(cx + s * 0.26, cy + s * 0.02));
                });
                frame.stroke(&walls, stroke.with_line_cap(LineCap::Round));
            }
            NavIconKind::Lyrics => {
                let cap_w = s * 0.28;
                let cap_h = s * 0.40;
                frame.stroke(
                    &Path::rounded_rectangle(
                        Point::new(cx - cap_w * 0.5, cy - s * 0.34),
                        Size::new(cap_w, cap_h),
                        (cap_w * 0.5).into(),
                    ),
                    stroke,
                );
                let cradle = Path::new(|b| {
                    b.move_to(Point::new(cx - s * 0.24, cy - s * 0.08));
                    b.bezier_curve_to(
                        Point::new(cx - s * 0.24, cy + s * 0.22),
                        Point::new(cx + s * 0.24, cy + s * 0.22),
                        Point::new(cx + s * 0.24, cy - s * 0.08),
                    );
                });
                frame.stroke(&cradle, stroke.with_line_cap(LineCap::Round));
                frame.stroke(
                    &Path::line(
                        Point::new(cx, cy + s * 0.16),
                        Point::new(cx, cy + s * 0.34),
                    ),
                    stroke,
                );
                frame.stroke(
                    &Path::line(
                        Point::new(cx - s * 0.18, cy + s * 0.34),
                        Point::new(cx + s * 0.18, cy + s * 0.34),
                    ),
                    stroke.with_line_cap(LineCap::Round),
                );
            }
        }
        });

        vec![geom]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiIconKind {
    WinMinimize,
    WinMaximize,
    WinRestore,
    WinClose,
    VolumeHigh,
    VolumeLow,
    VolumeMuted,
    Plus,
    Merge,
    Refresh,
    ExternalLink,
    PlayNext,
    Export,
    User,
    Lock,
    SignOut,
    ChevronUp,
    ChevronDown,
    CloseSmall,
    Expand,
    SidebarCollapse,
    SidebarExpand,
    Copy,
    Filter,
    Alert,
    Block,
    ChevronLeft,
    ChevronRight,
    SpeakerDevice,
    Radio,
    UserArtist,
}

/// Crisp hairline UI and window-chrome vector icons.
pub struct UiIcon {
    pub kind: UiIconKind,
    pub color: Color,
}

impl<M> Program<M> for UiIcon {
    type State = IconCacheState;

    fn draw(
        &self,
        state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let key = (
            self.kind as u8,
            color_key(self.color),
            bounds.width.to_bits(),
            bounds.height.to_bits(),
        );
        if state.last_key.get() != key {
            state.cache.clear();
            state.last_key.set(key);
        }
        let geom = state.cache.draw(renderer, bounds.size(), |frame| {
            let cx = bounds.width * 0.5;
            let cy = bounds.height * 0.5;
            let s = bounds.width.min(bounds.height);
            let stroke = Stroke::default().with_color(self.color).with_width(1.45);
        let thin_stroke = Stroke::default().with_color(self.color).with_width(1.3);

        match self.kind {
            UiIconKind::WinMinimize => {
                let half = s * 0.31;
                frame.stroke(
                    &Path::line(Point::new(cx - half, cy), Point::new(cx + half, cy)),
                    thin_stroke,
                );
            }
            UiIconKind::WinMaximize => {
                let side = s * 0.56;
                frame.stroke(
                    &Path::rectangle(
                        Point::new(cx - side * 0.5, cy - side * 0.5),
                        Size::new(side, side),
                    ),
                    thin_stroke,
                );
            }
            UiIconKind::WinRestore => {
                let side = s * 0.44;
                let off = s * 0.12;
                let front_x = cx - side * 0.5 - off * 0.45;
                let front_y = cy - side * 0.5 + off * 0.45;
                frame.stroke(
                    &Path::rectangle(Point::new(front_x, front_y), Size::new(side, side)),
                    thin_stroke,
                );
                let back = Path::new(|b| {
                    b.move_to(Point::new(front_x + off, front_y));
                    b.line_to(Point::new(front_x + off, front_y - off));
                    b.line_to(Point::new(front_x + off + side, front_y - off));
                    b.line_to(Point::new(front_x + off + side, front_y - off + side));
                    b.line_to(Point::new(front_x + side, front_y - off + side));
                });
                frame.stroke(&back, thin_stroke);
            }
            UiIconKind::WinClose => {
                let r = s * 0.26;
                frame.stroke(
                    &Path::line(Point::new(cx - r, cy - r), Point::new(cx + r, cy + r)),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(cx + r, cy - r), Point::new(cx - r, cy + r)),
                    stroke,
                );
            }
            UiIconKind::VolumeHigh | UiIconKind::VolumeLow | UiIconKind::VolumeMuted => {
                let speaker = Path::new(|b| {
                    b.move_to(Point::new(cx - s * 0.36, cy - s * 0.14));
                    b.line_to(Point::new(cx - s * 0.18, cy - s * 0.14));
                    b.line_to(Point::new(cx + s * 0.02, cy - s * 0.30));
                    b.line_to(Point::new(cx + s * 0.02, cy + s * 0.30));
                    b.line_to(Point::new(cx - s * 0.18, cy + s * 0.14));
                    b.line_to(Point::new(cx - s * 0.36, cy + s * 0.14));
                    b.close();
                });
                frame.fill(&speaker, self.color);

                match self.kind {
                    UiIconKind::VolumeHigh => {
                        let w1 = Path::new(|b| {
                            b.move_to(Point::new(cx + s * 0.14, cy - s * 0.16));
                            b.bezier_curve_to(
                                Point::new(cx + s * 0.24, cy - s * 0.07),
                                Point::new(cx + s * 0.24, cy + s * 0.07),
                                Point::new(cx + s * 0.14, cy + s * 0.16),
                            );
                        });
                        let w2 = Path::new(|b| {
                            b.move_to(Point::new(cx + s * 0.24, cy - s * 0.28));
                            b.bezier_curve_to(
                                Point::new(cx + s * 0.42, cy - s * 0.12),
                                Point::new(cx + s * 0.42, cy + s * 0.12),
                                Point::new(cx + s * 0.24, cy + s * 0.28),
                            );
                        });
                        frame.stroke(&w1, stroke);
                        frame.stroke(&w2, stroke);
                    }
                    UiIconKind::VolumeLow => {
                        let w1 = Path::new(|b| {
                            b.move_to(Point::new(cx + s * 0.15, cy - s * 0.18));
                            b.bezier_curve_to(
                                Point::new(cx + s * 0.27, cy - s * 0.08),
                                Point::new(cx + s * 0.27, cy + s * 0.08),
                                Point::new(cx + s * 0.15, cy + s * 0.18),
                            );
                        });
                        frame.stroke(&w1, stroke);
                    }
                    UiIconKind::VolumeMuted => {
                        let xr = s * 0.13;
                        let xcx = cx + s * 0.24;
                        frame.stroke(
                            &Path::line(Point::new(xcx - xr, cy - xr), Point::new(xcx + xr, cy + xr)),
                            stroke,
                        );
                        frame.stroke(
                            &Path::line(Point::new(xcx + xr, cy - xr), Point::new(xcx - xr, cy + xr)),
                            stroke,
                        );
                    }
                    _ => {}
                }
            }
            UiIconKind::Plus => {
                let r = s * 0.28;
                frame.stroke(
                    &Path::line(Point::new(cx - r, cy), Point::new(cx + r, cy)),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(cx, cy - r), Point::new(cx, cy + r)),
                    stroke,
                );
            }
            UiIconKind::Merge => {
                let l = cx - s * 0.34;
                frame.stroke(
                    &Path::line(Point::new(l, cy - s * 0.24), Point::new(cx + s * 0.24, cy - s * 0.24)),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(l, cy), Point::new(cx + s * 0.08, cy)),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(l, cy + s * 0.24), Point::new(cx - s * 0.02, cy + s * 0.24)),
                    stroke,
                );
                let px = cx + s * 0.22;
                let py = cy + s * 0.18;
                let pr = s * 0.15;
                frame.stroke(
                    &Path::line(Point::new(px - pr, py), Point::new(px + pr, py)),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(px, py - pr), Point::new(px, py + pr)),
                    stroke,
                );
            }
            UiIconKind::Refresh => {
                let r = s * 0.30;
                let start = -0.35_f32;
                let end = 4.65_f32;
                let steps = 16;
                let arc = Path::new(|b| {
                    for i in 0..=steps {
                        let t = i as f32 / steps as f32;
                        let a = start + (end - start) * t;
                        let p = Point::new(cx + a.cos() * r, cy + a.sin() * r);
                        if i == 0 {
                            b.move_to(p);
                        } else {
                            b.line_to(p);
                        }
                    }
                });
                frame.stroke(&arc, stroke);
                let tip = Point::new(cx + start.cos() * r, cy + start.sin() * r);
                frame.stroke(
                    &Path::line(tip, Point::new(tip.x - s * 0.16, tip.y - s * 0.02)),
                    stroke,
                );
                frame.stroke(
                    &Path::line(tip, Point::new(tip.x - s * 0.02, tip.y - s * 0.17)),
                    stroke,
                );
            }
            UiIconKind::ExternalLink => {
                let l = cx - s * 0.30;
                let t = cy - s * 0.22;
                let b_y = cy + s * 0.30;
                let r = cx + s * 0.22;
                let box_path = Path::new(|b| {
                    b.move_to(Point::new(cx - s * 0.02, t));
                    b.line_to(Point::new(l, t));
                    b.line_to(Point::new(l, b_y));
                    b.line_to(Point::new(r, b_y));
                    b.line_to(Point::new(r, cy + s * 0.02));
                });
                frame.stroke(&box_path, stroke);
                let tx = cx + s * 0.32;
                let ty = cy - s * 0.32;
                frame.stroke(
                    &Path::line(Point::new(cx - s * 0.02, cy + s * 0.02), Point::new(tx, ty)),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(tx - s * 0.20, ty), Point::new(tx, ty)),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(tx, ty + s * 0.20), Point::new(tx, ty)),
                    stroke,
                );
            }
            UiIconKind::PlayNext => {
                let l = cx - s * 0.34;
                frame.stroke(
                    &Path::line(Point::new(l, cy - s * 0.24), Point::new(cx + s * 0.26, cy - s * 0.24)),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(l, cy - s * 0.02), Point::new(cx + s * 0.08, cy - s * 0.02)),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(l, cy + s * 0.20), Point::new(cx - s * 0.02, cy + s * 0.20)),
                    stroke,
                );
                let px = cx + s * 0.22;
                let py = cy + s * 0.18;
                let pr = s * 0.14;
                frame.stroke(
                    &Path::line(Point::new(px - pr, py), Point::new(px + pr, py)),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(px, py - pr), Point::new(px, py + pr)),
                    stroke,
                );
            }
            UiIconKind::Export => {
                let l = cx - s * 0.30;
                let r = cx + s * 0.30;
                let b_y = cy + s * 0.30;
                let tray = Path::new(|b| {
                    b.move_to(Point::new(l, cy + s * 0.08));
                    b.line_to(Point::new(l, b_y));
                    b.line_to(Point::new(r, b_y));
                    b.line_to(Point::new(r, cy + s * 0.08));
                });
                frame.stroke(&tray, stroke);
                frame.stroke(
                    &Path::line(Point::new(cx, cy - s * 0.30), Point::new(cx, cy + s * 0.12)),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(cx - s * 0.16, cy - s * 0.03), Point::new(cx, cy + s * 0.13)),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(cx + s * 0.16, cy - s * 0.03), Point::new(cx, cy + s * 0.13)),
                    stroke,
                );
            }
            UiIconKind::User => {
                frame.stroke(&Path::circle(Point::new(cx, cy - s * 0.14), s * 0.16), stroke);
                let shoulders = Path::new(|b| {
                    b.move_to(Point::new(cx - s * 0.28, cy + s * 0.32));
                    b.bezier_curve_to(
                        Point::new(cx - s * 0.26, cy + s * 0.08),
                        Point::new(cx + s * 0.26, cy + s * 0.08),
                        Point::new(cx + s * 0.28, cy + s * 0.32),
                    );
                });
                frame.stroke(&shoulders, stroke);
            }
            UiIconKind::Lock => {
                let bw = s * 0.60;
                let bh = s * 0.44;
                frame.fill(
                    &Path::rectangle(Point::new(cx - bw * 0.5, cy - s * 0.02), Size::new(bw, bh)),
                    self.color,
                );
                let shackle = Path::new(|b| {
                    b.move_to(Point::new(cx - s * 0.18, cy));
                    b.line_to(Point::new(cx - s * 0.18, cy - s * 0.18));
                    b.bezier_curve_to(
                        Point::new(cx - s * 0.18, cy - s * 0.38),
                        Point::new(cx + s * 0.18, cy - s * 0.38),
                        Point::new(cx + s * 0.18, cy - s * 0.18),
                    );
                    b.line_to(Point::new(cx + s * 0.18, cy));
                });
                frame.stroke(&shackle, thin_stroke);
            }
            UiIconKind::SignOut => {
                let bracket = Path::new(|b| {
                    b.move_to(Point::new(cx - s * 0.04, cy - s * 0.28));
                    b.line_to(Point::new(cx - s * 0.30, cy - s * 0.28));
                    b.line_to(Point::new(cx - s * 0.30, cy + s * 0.28));
                    b.line_to(Point::new(cx - s * 0.04, cy + s * 0.28));
                });
                frame.stroke(&bracket, stroke);
                frame.stroke(
                    &Path::line(Point::new(cx - s * 0.10, cy), Point::new(cx + s * 0.32, cy)),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(cx + s * 0.16, cy - s * 0.16), Point::new(cx + s * 0.32, cy)),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(cx + s * 0.16, cy + s * 0.16), Point::new(cx + s * 0.32, cy)),
                    stroke,
                );
            }
            UiIconKind::ChevronUp => {
                let p = Path::new(|b| {
                    b.move_to(Point::new(cx - s * 0.26, cy + s * 0.12));
                    b.line_to(Point::new(cx, cy - s * 0.14));
                    b.line_to(Point::new(cx + s * 0.26, cy + s * 0.12));
                });
                frame.stroke(&p, stroke);
            }
            UiIconKind::ChevronDown => {
                let p = Path::new(|b| {
                    b.move_to(Point::new(cx - s * 0.26, cy - s * 0.12));
                    b.line_to(Point::new(cx, cy + s * 0.14));
                    b.line_to(Point::new(cx + s * 0.26, cy - s * 0.12));
                });
                frame.stroke(&p, stroke);
            }
            UiIconKind::CloseSmall => {
                let r = s * 0.24;
                frame.stroke(
                    &Path::line(Point::new(cx - r, cy - r), Point::new(cx + r, cy + r)),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(cx + r, cy - r), Point::new(cx - r, cy + r)),
                    stroke,
                );
            }
            UiIconKind::Expand => {
                let tr = Point::new(cx + s * 0.30, cy - s * 0.30);
                let bl = Point::new(cx - s * 0.30, cy + s * 0.30);
                frame.stroke(
                    &Path::line(Point::new(cx + s * 0.06, cy - s * 0.06), tr),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(tr.x - s * 0.20, tr.y), tr),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(tr.x, tr.y + s * 0.20), tr),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(cx - s * 0.06, cy + s * 0.06), bl),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(bl.x + s * 0.20, bl.y), bl),
                    stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(bl.x, bl.y - s * 0.20), bl),
                    stroke,
                );
            }
            UiIconKind::SidebarCollapse => {
                let frame_rect = Path::rectangle(
                    Point::new(cx - s * 0.36, cy - s * 0.28),
                    Size::new(s * 0.72, s * 0.56),
                );
                frame.stroke(&frame_rect, thin_stroke);
                let div_x = cx - s * 0.10;
                frame.stroke(
                    &Path::line(
                        Point::new(div_x, cy - s * 0.28),
                        Point::new(div_x, cy + s * 0.28),
                    ),
                    thin_stroke,
                );
                let chev = Path::new(|b| {
                    b.move_to(Point::new(cx + s * 0.16, cy - s * 0.11));
                    b.line_to(Point::new(cx + s * 0.05, cy));
                    b.line_to(Point::new(cx + s * 0.16, cy + s * 0.11));
                });
                frame.stroke(&chev, thin_stroke);
            }
            UiIconKind::SidebarExpand => {
                let frame_rect = Path::rectangle(
                    Point::new(cx - s * 0.36, cy - s * 0.28),
                    Size::new(s * 0.72, s * 0.56),
                );
                frame.stroke(&frame_rect, thin_stroke);
                let div_x = cx - s * 0.10;
                frame.stroke(
                    &Path::line(
                        Point::new(div_x, cy - s * 0.28),
                        Point::new(div_x, cy + s * 0.28),
                    ),
                    thin_stroke,
                );
                let chev = Path::new(|b| {
                    b.move_to(Point::new(cx + s * 0.06, cy - s * 0.11));
                    b.line_to(Point::new(cx + s * 0.17, cy));
                    b.line_to(Point::new(cx + s * 0.06, cy + s * 0.11));
                });
                frame.stroke(&chev, thin_stroke);
            }
            UiIconKind::Copy => {
                let rw = s * 0.46;
                let rh = s * 0.52;
                let front = Path::rectangle(
                    Point::new(cx - s * 0.12, cy - s * 0.14),
                    Size::new(rw, rh),
                );
                frame.stroke(&front, thin_stroke);
                let back = Path::new(|b| {
                    b.move_to(Point::new(cx - s * 0.18, cy + s * 0.16));
                    b.line_to(Point::new(cx - s * 0.34, cy + s * 0.16));
                    b.line_to(Point::new(cx - s * 0.34, cy - s * 0.36));
                    b.line_to(Point::new(cx + s * 0.12, cy - s * 0.36));
                    b.line_to(Point::new(cx + s * 0.12, cy - s * 0.20));
                });
                frame.stroke(&back, thin_stroke);
            }
            UiIconKind::Filter => {
                frame.stroke(
                    &Path::line(
                        Point::new(cx - s * 0.34, cy - s * 0.22),
                        Point::new(cx + s * 0.34, cy - s * 0.22),
                    ),
                    stroke,
                );
                frame.stroke(
                    &Path::line(
                        Point::new(cx - s * 0.22, cy),
                        Point::new(cx + s * 0.22, cy),
                    ),
                    stroke,
                );
                frame.stroke(
                    &Path::line(
                        Point::new(cx - s * 0.10, cy + s * 0.22),
                        Point::new(cx + s * 0.10, cy + s * 0.22),
                    ),
                    stroke,
                );
            }
            UiIconKind::Alert => {
                frame.stroke(
                    &Path::circle(Point::new(cx, cy), s * 0.37),
                    Stroke::default().with_color(self.color).with_width(1.4),
                );
                frame.stroke(
                    &Path::line(
                        Point::new(cx, cy - s * 0.18),
                        Point::new(cx, cy + s * 0.05),
                    ),
                    Stroke::default()
                        .with_color(self.color)
                        .with_width(1.55)
                        .with_line_cap(LineCap::Round),
                );
                frame.fill(
                    &Path::circle(Point::new(cx, cy + s * 0.19), (s * 0.062).max(0.95)),
                    self.color,
                );
            }
            UiIconKind::Block => {
                let r = s * 0.35;
                let d = r * 0.707;
                frame.stroke(&Path::circle(Point::new(cx, cy), r), stroke);
                frame.stroke(
                    &Path::line(Point::new(cx - d, cy + d), Point::new(cx + d, cy - d)),
                    stroke,
                );
            }
            UiIconKind::ChevronLeft => {
                let p = Path::new(|b| {
                    b.move_to(Point::new(cx + s * 0.14, cy - s * 0.28));
                    b.line_to(Point::new(cx - s * 0.16, cy));
                    b.line_to(Point::new(cx + s * 0.14, cy + s * 0.28));
                });
                frame.stroke(&p, stroke.with_line_cap(LineCap::Round));
            }
            UiIconKind::ChevronRight => {
                let p = Path::new(|b| {
                    b.move_to(Point::new(cx - s * 0.14, cy - s * 0.28));
                    b.line_to(Point::new(cx + s * 0.16, cy));
                    b.line_to(Point::new(cx - s * 0.14, cy + s * 0.28));
                });
                frame.stroke(&p, stroke.with_line_cap(LineCap::Round));
            }
            UiIconKind::SpeakerDevice => {
                // Spotify-Connect style speaker cabinet + broadcast wave
                let cab_x = cx - s * 0.34;
                let cab_y = cy - s * 0.36;
                let cab_w = s * 0.44;
                let cab_h = s * 0.72;
                frame.stroke(
                    &Path::rounded_rectangle(
                        Point::new(cab_x, cab_y),
                        Size::new(cab_w, cab_h),
                        2.0.into(),
                    ),
                    thin_stroke,
                );
                let mid_x = cab_x + cab_w * 0.5;
                frame.fill(&Path::circle(Point::new(mid_x, cy - s * 0.17), s * 0.06), self.color);
                frame.stroke(
                    &Path::circle(Point::new(mid_x, cy + s * 0.12), s * 0.12),
                    thin_stroke,
                );
                let w1 = Path::new(|b| {
                    b.move_to(Point::new(cx + s * 0.22, cy - s * 0.18));
                    b.bezier_curve_to(
                        Point::new(cx + s * 0.34, cy - s * 0.08),
                        Point::new(cx + s * 0.34, cy + s * 0.08),
                        Point::new(cx + s * 0.22, cy + s * 0.18),
                    );
                });
                frame.stroke(&w1, thin_stroke.with_line_cap(LineCap::Round));
                let w2 = Path::new(|b| {
                    b.move_to(Point::new(cx + s * 0.32, cy - s * 0.30));
                    b.bezier_curve_to(
                        Point::new(cx + s * 0.46, cy - s * 0.12),
                        Point::new(cx + s * 0.46, cy + s * 0.12),
                        Point::new(cx + s * 0.32, cy + s * 0.30),
                    );
                });
                frame.stroke(&w2, thin_stroke.with_line_cap(LineCap::Round));
            }
            UiIconKind::Radio => {
                frame.fill(&Path::circle(Point::new(cx, cy), s * 0.09), self.color);
                let rs = thin_stroke.with_line_cap(LineCap::Round);
                for (dx, dy) in [(0.19_f32, 0.17_f32), (0.33_f32, 0.29_f32)] {
                    let left = Path::new(|b| {
                        b.move_to(Point::new(cx - s * dx * 0.72, cy - s * dy));
                        b.quadratic_curve_to(
                            Point::new(cx - s * (dx + 0.08), cy),
                            Point::new(cx - s * dx * 0.72, cy + s * dy),
                        );
                    });
                    let right = Path::new(|b| {
                        b.move_to(Point::new(cx + s * dx * 0.72, cy - s * dy));
                        b.quadratic_curve_to(
                            Point::new(cx + s * (dx + 0.08), cy),
                            Point::new(cx + s * dx * 0.72, cy + s * dy),
                        );
                    });
                    frame.stroke(&left, rs);
                    frame.stroke(&right, rs);
                }
            }
            UiIconKind::UserArtist => {
                frame.stroke(&Path::circle(Point::new(cx, cy - s * 0.15), s * 0.16), stroke);
                let shoulders = Path::new(|b| {
                    b.move_to(Point::new(cx - s * 0.30, cy + s * 0.33));
                    b.bezier_curve_to(
                        Point::new(cx - s * 0.27, cy + s * 0.07),
                        Point::new(cx + s * 0.27, cy + s * 0.07),
                        Point::new(cx + s * 0.30, cy + s * 0.33),
                    );
                });
                frame.stroke(&shoulders, stroke.with_line_cap(LineCap::Round));
            }
        }
        });

        vec![geom]
    }
}

/// Bespoke True Shuffle Sonic DJ emblem inspired by assets/logo.png.
pub struct DjOrbIcon {
    pub active: bool,
    pub speaking: bool,
    pub phase: f32,
    pub alpha: f32,
}

impl<M> Program<M> for DjOrbIcon {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let a = self.alpha.clamp(0.0, 1.0);
        if a <= 0.001 {
            return Vec::new();
        }
        let mut frame = Frame::new(renderer, bounds.size());
        let cx = bounds.width * 0.5;
        let cy = bounds.height * 0.5;
        let s = bounds.width.min(bounds.height);
        let center = Point::new(cx, cy);
        let pulse = if self.active || self.speaking {
            (self.phase * 3.2).sin() * 0.5 + 0.5
        } else {
            0.0
        };

        // 1. Atmospheric dual halo.
        let warm_alpha = if self.speaking {
            0.30
        } else if self.active {
            0.20
        } else {
            0.09
        };
        let violet_alpha = if self.speaking {
            0.22
        } else if self.active {
            0.14
        } else {
            0.06
        };
        frame.fill(
            &Path::circle(center, s * (0.49 + 0.02 * pulse)),
            Color::from_rgba(1.0, 0.36, 0.08, warm_alpha * a),
        );
        frame.fill(
            &Path::circle(center, s * 0.43),
            Color::from_rgba(0.62, 0.46, 0.96, violet_alpha * a),
        );

        // 2. Obsidian disc core.
        let r = s * 0.39;
        frame.fill(
            &Path::circle(center, r),
            Color {
                a,
                ..Color::from_rgb8(0x0D, 0x10, 0x18)
            },
        );

        // 3. Signature dual-tone ring (12-segment polylines for crisp arcs at 14-28px).
        let ring_w = (s * 0.075).max(1.25);
        let draw_arc = |frame: &mut Frame, start_a: f32, end_a: f32, color: Color| {
            let steps = 12usize;
            let p = Path::new(|b| {
                for i in 0..=steps {
                    let t = i as f32 / steps as f32;
                    let ang = start_a + (end_a - start_a) * t;
                    let pt = Point::new(cx + ang.cos() * r, cy + ang.sin() * r);
                    if i == 0 {
                        b.move_to(pt);
                    } else {
                        b.line_to(pt);
                    }
                }
            });
            frame.stroke(
                &p,
                Stroke::default()
                    .with_color(Color { a, ..color })
                    .with_width(ring_w)
                    .with_line_cap(LineCap::Round),
            );
        };
        draw_arc(
            &mut frame,
            std::f32::consts::PI * 0.60,
            std::f32::consts::PI * 1.60,
            Color::from_rgb8(0xFF, 0x62, 0x24),
        );
        draw_arc(
            &mut frame,
            -std::f32::consts::PI * 0.40,
            std::f32::consts::PI * 0.60,
            Color::from_rgb8(0x9D, 0x84, 0xF7),
        );

        // 4. Five sculpted True Shuffle spectrum waveform bars.
        let bar_colors = [
            Color::from_rgb8(0xFF, 0x55, 0x00),
            Color::from_rgb8(0xFF, 0x86, 0x52),
            Color::from_rgb8(0xF2, 0x92, 0x9A),
            Color::from_rgb8(0xBE, 0x90, 0xE4),
            Color::from_rgb8(0x8A, 0xA6, 0xFF),
        ];
        let base_fracs = [0.30_f32, 0.56_f32, 0.72_f32, 0.58_f32, 0.34_f32];
        let bar_w = (s * 0.078).max(1.4);
        let gap = (s * 0.042).max(0.8);
        let total_w = bar_w * 5.0 + gap * 4.0;
        let start_x = cx - total_w * 0.5;
        let speed = if self.speaking { 7.5 } else { 2.8 };
        let amp = if self.speaking {
            0.22
        } else if self.active {
            0.09
        } else {
            0.0
        };
        for (i, (&base, &col)) in base_fracs.iter().zip(bar_colors.iter()).enumerate() {
            let mod_val = if amp > 0.0 {
                let wave = (self.phase * speed + i as f32 * 1.15).sin();
                wave * amp
            } else {
                0.0
            };
            let frac = (base + mod_val).clamp(0.22, 0.78);
            let bar_h = (r * 2.0 * frac).max(bar_w);
            let x = start_x + i as f32 * (bar_w + gap);
            let y = cy - bar_h * 0.5;
            frame.fill(
                &Path::rounded_rectangle(
                    Point::new(x, y),
                    Size::new(bar_w, bar_h),
                    (bar_w * 0.5).into(),
                ),
                Color { a, ..col },
            );
        }

        vec![frame.into_geometry()]
    }
}

/// Three staggered bouncing iMessage typing indicator dots.
pub struct TypingDotsIcon {
    pub phase: f32,
    pub color: Color,
}

impl<M> Program<M> for TypingDotsIcon {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let cx = bounds.width * 0.5;
        let cy = bounds.height * 0.5 + 1.4;
        let r = 3.2_f32;
        let spacing = 9.5_f32;

        for i in 0..3 {
            let wave = (self.phase * 5.8 - i as f32 * 0.95).sin().max(0.0);
            let x = cx + (i as f32 - 1.0) * spacing;
            let y = cy - wave * 3.4;
            let a = ((0.34 + wave * 0.66) * self.color.a).clamp(0.0, 1.0);
            frame.fill(
                &Path::circle(Point::new(x, y), r),
                Color { a, ..self.color },
            );
        }

        vec![frame.into_geometry()]
    }
}

/// Minimalist animated wave capsules and sleek progress pill for the boot splash screen.
pub struct BootSplashWaveIcon {
    pub phase: f32,
    pub progress: f32,
    pub alpha: f32,
    pub accent: Color,
    pub track_bg: Color,
}

impl<M> Program<M> for BootSplashWaveIcon {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let a = self.alpha.clamp(0.0, 1.0);
        let cx = bounds.width * 0.5;

        // 5 undulating rounded wave capsules centered above the progress pill.
        let bar_w = 3.5_f32;
        let gap = 5.5_f32;
        let count = 5usize;
        let total_w = count as f32 * bar_w + (count - 1) as f32 * gap;
        let start_x = cx - total_w * 0.5;
        let wave_cy = 9.0_f32;
        let bases = [0.42_f32, 0.72, 1.0, 0.72, 0.42];
        for (i, &base) in bases.iter().enumerate() {
            let mod_val = (self.phase * 4.2 + i as f32 * 0.85).sin() * 0.28 + 0.72;
            let bar_h = (15.0 * base * mod_val).clamp(4.0, 16.0);
            let x = start_x + i as f32 * (bar_w + gap);
            let y = wave_cy - bar_h * 0.5;
            let bar_a = ((0.55 + 0.45 * base) * a).clamp(0.0, 1.0);
            frame.fill(
                &Path::rounded_rectangle(
                    Point::new(x, y),
                    Size::new(bar_w, bar_h),
                    (bar_w * 0.5).into(),
                ),
                Color { a: bar_a, ..self.accent },
            );
        }

        // Sleek 140x3 px progress track pill with animated accent fill.
        let track_w = 140.0_f32.min(bounds.width);
        let track_h = 3.0_f32;
        let track_x = cx - track_w * 0.5;
        let track_y = bounds.height - track_h - 1.0;
        frame.fill(
            &Path::rounded_rectangle(
                Point::new(track_x, track_y),
                Size::new(track_w, track_h),
                1.5.into(),
            ),
            Color {
                a: self.track_bg.a * a,
                ..self.track_bg
            },
        );
        let fill_w = (track_w * self.progress.clamp(0.08, 1.0)).max(8.0);
        frame.fill(
            &Path::rounded_rectangle(
                Point::new(track_x, track_y),
                Size::new(fill_w, track_h),
                1.5.into(),
            ),
            Color { a, ..self.accent },
        );

        vec![frame.into_geometry()]
    }
}

/// Soft concentric translucent aura rendered behind the Fullscreen album artwork.
pub struct AmbientCoverAura {
    pub color: Color,
    pub alpha: f32,
    pub boost: f32,
}

impl<M> Program<M> for AmbientCoverAura {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let a = self.alpha.clamp(0.0, 1.0);
        if a <= 0.005 {
            return Vec::new();
        }
        let boost = self.boost.clamp(0.0, 1.0);
        let mult = 1.0 + 0.45 * boost;
        let center = Point::new(bounds.width * 0.5, bounds.height * 0.5);
        let max_r = bounds.width.min(bounds.height) * 0.5;
        let mut frame = Frame::new(renderer, bounds.size());
        for (r_frac, base_a) in [(0.98_f32, 0.08_f32), (0.84, 0.13), (0.70, 0.18)] {
            frame.fill(
                &Path::circle(center, (max_r * r_frac).max(1.0)),
                Color {
                    a: (base_a * a * mult).clamp(0.0, 0.55),
                    ..self.color
                },
            );
        }
        vec![frame.into_geometry()]
    }
}

/// Expanding, fading accent ring emitted around the primary Play/Pause button on click.
pub struct PlayPulseHalo {
    pub progress: f32,
    pub accent: Color,
}

impl<M> Program<M> for PlayPulseHalo {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let p = self.progress.clamp(0.0, 1.0);
        if p >= 0.99 {
            return Vec::new();
        }
        let fade = 1.0 - p;
        let center = Point::new(bounds.width * 0.5, bounds.height * 0.5);
        let max_r = bounds.width.min(bounds.height) * 0.5;
        let radius = max_r * (0.64 + 0.34 * p);
        let mut frame = Frame::new(renderer, bounds.size());
        frame.fill(
            &Path::circle(center, radius),
            Color {
                a: 0.16 * fade * fade,
                ..self.accent
            },
        );
        frame.stroke(
            &Path::circle(center, radius),
            Stroke::default()
                .with_width((2.2 * fade).max(0.8))
                .with_color(Color {
                    a: 0.58 * fade,
                    ..self.accent
                }),
        );
        vec![frame.into_geometry()]
    }
}
