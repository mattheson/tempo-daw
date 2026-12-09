//! Platform-agnostic Tempo application state and frame emitter.
//!
//! Receives normalized [`PlatformEvent`]s in top-left logical points and emits [`QuadInstance`]s
//! without knowing anything about AppKit or OS event loops.

use crate::platform::{
    CursorHint, EventOutcome, Key, MouseButton, PlatformApp, PlatformEvent, TitlebarHit,
};
use crate::quad::{ClipRect, Direction, QuadInstance};
use crate::theme::Theme;

const TITLEBAR_HEIGHT: f32 = 44.0;
const CARD_X: f32 = 48.0;
const CARD_Y: f32 = 80.0;
const CARD_W: f32 = 260.0;
const CARD_H: f32 = 96.0;

/// Top-level platform-agnostic application state.
pub struct App {
    cursor: Option<(f32, f32)>,
    card_hovered: bool,
    playing: bool,
    scroll_offset_x: f32,
}

impl App {
    pub fn new() -> Self {
        Self {
            cursor: None,
            card_hovered: false,
            playing: false,
            scroll_offset_x: 0.0,
        }
    }

    fn card_contains(&self, pos: (f32, f32)) -> bool {
        let x = CARD_X + self.scroll_offset_x;
        pos.0 >= x && pos.0 < x + CARD_W && pos.1 >= CARD_Y && pos.1 < CARD_Y + CARD_H
    }
}

impl PlatformApp for App {
    fn on_event(&mut self, event: PlatformEvent) -> EventOutcome {
        match event {
            PlatformEvent::MouseMoved { pos, .. } => {
                self.cursor = Some(pos);
                let hovered = self.card_contains(pos);
                let redraw = hovered != self.card_hovered;
                self.card_hovered = hovered;
                EventOutcome {
                    handled: true,
                    redraw,
                    titlebar: TitlebarHit::None,
                }
            }
            PlatformEvent::MouseExited | PlatformEvent::FocusLost => {
                self.cursor = None;
                let redraw = self.card_hovered;
                self.card_hovered = false;
                EventOutcome {
                    handled: true,
                    redraw,
                    titlebar: TitlebarHit::None,
                }
            }
            PlatformEvent::MouseDown {
                pos,
                button: MouseButton::Left,
                click_count,
                ..
            } => {
                if self.card_contains(pos) {
                    self.playing = !self.playing;
                    return EventOutcome {
                        handled: true,
                        redraw: true,
                        titlebar: TitlebarHit::None,
                    };
                }
                let titlebar = if pos.1 < TITLEBAR_HEIGHT {
                    if click_count >= 2 {
                        TitlebarHit::DoubleClick
                    } else {
                        TitlebarHit::Drag
                    }
                } else {
                    TitlebarHit::None
                };
                EventOutcome {
                    handled: titlebar != TitlebarHit::None,
                    redraw: false,
                    titlebar,
                }
            }
            PlatformEvent::Scroll { dx, dy, .. } => {
                let delta = if dx.abs() > 0.01 { dx } else { dy };
                let next = (self.scroll_offset_x + delta).clamp(0.0, 400.0);
                let redraw = (next - self.scroll_offset_x).abs() > 0.01;
                self.scroll_offset_x = next;
                if let Some(pos) = self.cursor {
                    self.card_hovered = self.card_contains(pos);
                }
                EventOutcome {
                    handled: true,
                    redraw,
                    titlebar: TitlebarHit::None,
                }
            }
            PlatformEvent::KeyDown {
                key: Key::Space,
                modifiers,
            } if !modifiers.command() && !modifiers.alt => {
                self.playing = !self.playing;
                EventOutcome {
                    handled: true,
                    redraw: true,
                    titlebar: TitlebarHit::None,
                }
            }
            _ => EventOutcome::default(),
        }
    }

    fn draw(
        &mut self,
        logical_size: (f32, f32),
        scale_factor: f32,
        quads: &mut Vec<QuadInstance>,
    ) {
        let px1 = 1.0 / scale_factor;
        let card_x = CARD_X + self.scroll_offset_x;
        let card_clip = ClipRect::new(card_x, CARD_Y, CARD_W, CARD_H);

        // Unified titlebar / transport bar strip + 1 physical-pixel bottom divider.
        quads.push(QuadInstance::rect(
            0.0,
            0.0,
            logical_size.0,
            TITLEBAR_HEIGHT,
            Theme::PANEL.opaque(),
        ));
        quads.push(QuadInstance::rect(
            0.0,
            TITLEBAR_HEIGHT,
            logical_size.0,
            px1,
            Theme::line2(),
        ));

        // Interactive rounded card demonstrating hover, click/Space toggle, and scroll.
        let card_fill = if self.card_hovered {
            Theme::CONTROL.opaque()
        } else {
            Theme::RAISED.opaque()
        };
        let card_border = if self.playing {
            Theme::ACCENT.opaque()
        } else if self.card_hovered {
            Theme::line3()
        } else {
            Theme::line2()
        };
        quads.push(
            QuadInstance::rect(card_x, CARD_Y, CARD_W, CARD_H, card_fill)
                .with_radius(8.0)
                .with_border(1.0, card_border),
        );

        // Clipped translucent accent overlay inside the card.
        quads.push(
            QuadInstance::rect(
                card_x + 152.0,
                CARD_Y + 30.0,
                180.0,
                96.0,
                Theme::HOT.alpha(0.45),
            )
            .with_radius(6.0)
            .with_clip(card_clip),
        );

        // Play triangle icon toggling between neutral and ice-blue accent.
        let icon_color = if self.playing {
            Theme::ACCENT.opaque()
        } else {
            Theme::TEXT_SECONDARY.opaque()
        };
        quads.push(QuadInstance::triangle(
            card_x + 28.0,
            CARD_Y + 36.0,
            18.0,
            22.0,
            Direction::Right,
            icon_color,
        ));
    }

    fn cursor_hint(&self) -> CursorHint {
        if self.card_hovered {
            CursorHint::Pointer
        } else {
            CursorHint::Default
        }
    }
}
