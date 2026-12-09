//! Platform-agnostic Tempo application state and declarative UI assembly.
//!
//! Pairs domain state ([`AppState`]) with a persistent [`UiTree`] and [`InteractionState`],
//! translating [`PlatformEvent`]s into UI interactions and populating [`Scene`] each frame.

use crate::geom::{Rect, Vec2};
use crate::platform::{
    CursorHint, EventOutcome, Key, MouseButton, PlatformEvent, TitlebarHit,
};
use crate::quad::Direction;
use crate::scene::Scene;
use crate::text::FontFace;
use crate::theme::Theme;
use crate::ui::{Align, ElementId, InteractionState, Ui, UiTree, div, text, text_style};

const TITLEBAR_HEIGHT: f32 = 44.0;
#[cfg(target_os = "macos")]
const TRAFFIC_LIGHT_SPACER: f32 = 76.0;
#[cfg(not(target_os = "macos"))]
const TRAFFIC_LIGHT_SPACER: f32 = 12.0;

/// Mutable application state passed to UI event handlers and read during frame building.
pub struct AppState {
    playing: bool,
    scroll_x: f32,
}

impl AppState {
    fn new() -> Self {
        Self {
            playing: false,
            scroll_x: 0.0,
        }
    }

    fn toggle_playback(&mut self) {
        self.playing = !self.playing;
    }

    fn scroll(&mut self, delta: f32) {
        self.scroll_x = (self.scroll_x + delta).clamp(0.0, 400.0);
    }
}

/// Top-level platform-agnostic host owning [`AppState`], [`UiTree`], and [`InteractionState`].
pub struct App {
    state: AppState,
    ui: UiTree<AppState>,
    interaction: InteractionState<AppState>,
}

impl App {
    pub fn new() -> Self {
        Self {
            state: AppState::new(),
            ui: UiTree::default(),
            interaction: InteractionState::default(),
        }
    }
    /// Handle one platform input or focus event.
    pub fn on_event(&mut self, event: PlatformEvent) -> EventOutcome {
        match event {
            PlatformEvent::MouseMoved { pos, modifiers } => {
                let redraw = self
                    .interaction
                    .on_cursor_moved(pos, modifiers, &mut self.state);
                EventOutcome {
                    handled: true,
                    redraw,
                    titlebar: TitlebarHit::None,
                }
            }
            PlatformEvent::MouseExited => EventOutcome {
                handled: true,
                redraw: self.interaction.on_cursor_left(),
                titlebar: TitlebarHit::None,
            },
            PlatformEvent::FocusLost => EventOutcome {
                handled: true,
                redraw: self.interaction.cancel_active(),
                titlebar: TitlebarHit::None,
            },
            PlatformEvent::MouseDown {
                pos,
                button: MouseButton::Left,
                click_count,
                modifiers,
            } => {
                let hit = self
                    .interaction
                    .on_left_press(pos, modifiers, &mut self.state);
                if hit {
                    EventOutcome {
                        handled: true,
                        redraw: true,
                        titlebar: TitlebarHit::None,
                    }
                } else if pos.y < TITLEBAR_HEIGHT {
                    EventOutcome {
                        handled: true,
                        redraw: false,
                        titlebar: if click_count >= 2 {
                            TitlebarHit::DoubleClick
                        } else {
                            TitlebarHit::Drag
                        },
                    }
                } else {
                    EventOutcome::default()
                }
            }
            PlatformEvent::MouseUp {
                pos,
                button: MouseButton::Left,
                ..
            } => EventOutcome {
                handled: true,
                redraw: self.interaction.on_left_release(pos, &mut self.state),
                titlebar: TitlebarHit::None,
            },
            PlatformEvent::MouseDown {
                pos,
                button: MouseButton::Middle,
                ..
            } => EventOutcome {
                handled: self.interaction.on_middle_press(pos),
                redraw: false,
                titlebar: TitlebarHit::None,
            },
            PlatformEvent::MouseUp {
                button: MouseButton::Middle,
                ..
            } => EventOutcome {
                handled: true,
                redraw: self.interaction.on_middle_release(),
                titlebar: TitlebarHit::None,
            },
            PlatformEvent::Scroll {
                pos,
                delta,
                modifiers,
            } => {
                let handled = self
                    .interaction
                    .on_scroll(pos, delta, modifiers, &mut self.state);
                EventOutcome {
                    handled,
                    redraw: handled,
                    titlebar: TitlebarHit::None,
                }
            }
            PlatformEvent::Pinch {
                pos,
                delta,
                modifiers,
            } => {
                let handled =
                    self.interaction
                        .on_pinch(pos, delta, modifiers, &mut self.state);
                EventOutcome {
                    handled,
                    redraw: handled,
                    titlebar: TitlebarHit::None,
                }
            }
            PlatformEvent::KeyDown {
                key: Key::Space,
                modifiers,
            } if !modifiers.command() && !modifiers.alt => {
                self.state.toggle_playback();
                EventOutcome {
                    handled: true,
                    redraw: true,
                    titlebar: TitlebarHit::None,
                }
            }
            _ => EventOutcome::default(),
        }
    }

    /// Populate `scene` for `logical_size` in top-left logical points at HiDPI `scale_factor`.
    pub fn draw(&mut self, logical_size: Vec2, scale_factor: f32, scene: &mut Scene) {
        let state = &self.state;
        self.ui.render(
            state,
            logical_size,
            scale_factor,
            &mut self.interaction,
            scene,
            |ui| build_ui(ui, state, scale_factor),
        );
    }

    /// Current cursor icon hint for the pointer location.
    pub fn cursor_hint(&self) -> CursorHint {
        self.interaction.cursor_hint()
    }

    /// Return `true` while continuous display-synced frames are needed (e.g. playback or meters).
    pub fn wants_animation(&self) -> bool {
        false
    }
}

fn build_ui(ui: &mut Ui<'_, AppState>, state: &AppState, scale: f32) {
    let px1 = 1.0 / scale;
    let playing = state.playing;

    ui.div(div().col().fill(), |ui| {
        // Unified titlebar / transport bar.
        ui.div(
            div()
                .row()
                .h(TITLEBAR_HEIGHT)
                .fill_w()
                .align_items(Align::Center)
                .p_xy(12.0, 0.0)
                .bg(Theme::PANEL.opaque()),
            |ui| {
                ui.leaf(div().w(TRAFFIC_LIGHT_SPACER));
                ui.div(
                    div()
                        .id("transport_play")
                        .row()
                        .size(28.0, 22.0)
                        .center()
                        .rounded(5.0)
                        .bg(if playing {
                            Theme::ACCENT.opaque()
                        } else {
                            Theme::CONTROL.opaque()
                        })
                        .hover_bg(if playing {
                            Theme::ACCENT.opaque()
                        } else {
                            Theme::CONTROL_HOVER.opaque()
                        })
                        .active_bg(Theme::RAISED.opaque())
                        .on_click(|s: &mut AppState| s.toggle_playback()),
                    |ui| {
                        ui.div(div().size(10.0, 12.0), |ui| {
                            ui.paint_canvas(move |s, bounds, cx| {
                                let icon_color = if s.playing {
                                    Theme::ACCENT_INK.opaque()
                                } else {
                                    Theme::TEXT_PRIMARY.opaque()
                                };
                                cx.triangle(
                                    bounds.x,
                                    bounds.y,
                                    bounds.w,
                                    bounds.h,
                                    Direction::Right,
                                    icon_color,
                                );
                            });
                        });
                    },
                );
                ui.leaf(div().w(10.0));
                ui.div(
                    div()
                        .row()
                        .h(22.0)
                        .align_items(Align::Center)
                        .p_xy(8.0, 0.0)
                        .gap(6.0)
                        .rounded(5.0)
                        .bg(Theme::WELL.opaque())
                        .border(1.0, Theme::line2()),
                    |ui| {
                        ui.text(
                            text(if playing { "PLAYING" } else { "STOPPED" })
                                .mono_medium()
                                .size(11.0)
                                .color(if playing {
                                    Theme::ACCENT.opaque()
                                } else {
                                    Theme::TEXT_SECONDARY.opaque()
                                }),
                        );
                        ui.text_fmt(
                            format_args!("x={:.0}", state.scroll_x),
                            text_style()
                                .mono()
                                .size(11.0)
                                .color(Theme::TEXT_TERTIARY.opaque()),
                        );
                    },
                );
            },
        );

        // 1 physical-pixel divider under the transport bar.
        ui.leaf(div().h(px1).fill_w().bg(Theme::line2()));

        // Main workspace canvas area.
        ui.div(div().col().fill().clip().bg(Theme::LANE.opaque()), |ui| {
            ui.canvas(
                |s, bounds, cx| {
                    let bg_id = ElementId::new("workspace_bg");
                    cx.insert_hitbox(bg_id, bounds);
                    cx.on_scroll(bg_id, |ev, app| {
                        let delta = if ev.delta.x.abs() > 0.01 {
                            ev.delta.x
                        } else {
                            ev.delta.y
                        };
                        app.scroll(delta);
                    });

                    let card = Rect::new(bounds.x + 48.0 + s.scroll_x, bounds.y + 36.0, 260.0, 96.0);
                    let card_id = ElementId::new("demo_card");
                    cx.insert_hitbox(card_id, card);
                    cx.set_cursor(card_id, CursorHint::Pointer);
                    cx.on_click(card_id, |app| app.toggle_playback());
                },
                |s, bounds, cx| {
                    let card = Rect::new(bounds.x + 48.0 + s.scroll_x, bounds.y + 36.0, 260.0, 96.0);
                    let card_id = ElementId::new("demo_card");
                    let hovered = cx.is_hovered(card_id);
                    let fill = if hovered {
                        Theme::CONTROL.opaque()
                    } else {
                        Theme::RAISED.opaque()
                    };
                    let border = if s.playing {
                        Theme::ACCENT.opaque()
                    } else if hovered {
                        Theme::line3()
                    } else {
                        Theme::line2()
                    };
                    cx.rounded_rect(card.x, card.y, card.w, card.h, 8.0, fill, 1.0, border);

                    cx.push_clip(card);
                    cx.fill_rounded_rect(
                        card.x + 152.0,
                        card.y + 30.0,
                        180.0,
                        96.0,
                        6.0,
                        Theme::HOT.alpha(0.45),
                    );
                    cx.pop_clip();

                    let icon_color = if s.playing {
                        Theme::ACCENT.opaque()
                    } else {
                        Theme::TEXT_SECONDARY.opaque()
                    };
                    cx.triangle(
                        card.x + 28.0,
                        card.y + 36.0,
                        18.0,
                        22.0,
                        Direction::Right,
                        icon_color,
                    );
                    cx.text(
                        card.x + 58.0,
                        card.y + 30.0,
                        "Tempo",
                        15.0,
                        FontFace::UiMedium,
                        Theme::TEXT_PRIMARY.opaque(),
                    );
                    cx.text(
                        card.x + 58.0,
                        card.y + 52.0,
                        "Click or press Space",
                        12.0,
                        FontFace::UiRegular,
                        Theme::TEXT_SECONDARY.opaque(),
                    );
                },
            );
        });
    });
}
