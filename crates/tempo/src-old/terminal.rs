use std::io::{stdout, Write};

use crossterm::{
    cursor::MoveTo,
    event::{
        Event, KeyCode, KeyModifiers, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
        PushKeyboardEnhancementFlags,
    },
    execute,
    terminal::Clear,
};
use rtrb::PushError;

use crate::synth::Midi;

/// Check for kitty's progressive keyboard enhancement protocol
pub fn check_kitty() {
    if !crossterm::terminal::supports_keyboard_enhancement().unwrap() {
        panic!("terminal emulator with progressive keyboard enhancement required");
    }
}

const MIDI_CMINUS1: u8 = 0;
const MIDI_C0: u8 = 12;
const MIDI_C1: u8 = 24;
const MIDI_C2: u8 = 36;
const MIDI_C3: u8 = 48;
const MIDI_C4: u8 = 60;
const MIDI_C5: u8 = 72;
const MIDI_C6: u8 = 84;
const MIDI_C7: u8 = 96;
const MIDI_C8: u8 = 108;
const MIDI_C9: u8 = 120;

fn keycode_to_midi(key: char, oct_offset: u8) -> Option<u8> {
    let note_off: u8 = match key.to_ascii_lowercase() {
        // lower
        'z' => Some(0),
        's' => Some(1),
        'x' => Some(2),
        'd' => Some(3),
        'c' => Some(4),
        'v' => Some(5),
        'g' => Some(6),
        'b' => Some(7),
        'h' => Some(8),
        'n' => Some(9),
        'j' => Some(10),
        'm' => Some(11),
        // upper
        'q' => Some(12),
        '2' => Some(13),
        'w' => Some(14),
        '3' => Some(15),
        'e' => Some(16),
        'r' => Some(17),
        '5' => Some(18),
        't' => Some(19),
        '6' => Some(20),
        'y' => Some(21),
        '7' => Some(22),
        'u' => Some(23),
        _ => None,
    }?;

    oct_offset.checked_add(note_off)
}

pub fn terminal_keyboard_midi(mut prod: rtrb::Producer<Midi>) {
    crossterm::terminal::enable_raw_mode().unwrap();
    let mut stdout = stdout();

    execute!(
        stdout,
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::REPORT_EVENT_TYPES)
    )
    .unwrap();

    let mut oct_offset: u8 = MIDI_C3;

    loop {
        let e = crossterm::event::read().unwrap();

        let e = match e {
            Event::Key(e) => e,
            _ => continue,
        };

        if matches!(e.code, KeyCode::Char('c')) && e.modifiers.contains(KeyModifiers::CONTROL) {
            break;
        }

        if e.is_repeat() {
            continue;
        }

        if e.code.is_up() && e.is_press() {
            if oct_offset < MIDI_C8 {
                oct_offset += 12;
            }
        }

        if e.code.is_down() && e.is_press() {
            if oct_offset > MIDI_CMINUS1 {
                oct_offset -= 12;
            }
        }

        let midi: Option<u8> = match e.code {
            KeyCode::Char(c) => keycode_to_midi(c, oct_offset),
            _ => None,
        };

        let (_col, row) = crossterm::cursor::position().unwrap();

        execute!(
            stdout,
            MoveTo(0, row - 2),
            Clear(crossterm::terminal::ClearType::FromCursorDown)
        )
        .unwrap();

        print!(
            "ctrl-c to exit\r\noctave: {}\r\nmidi: {} ({}, {})",
            oct_offset,
            match midi {
                Some(m) => m.to_string(),
                None => "none".into(),
            },
            e.code,
            if e.is_press() { "pressed" } else { "released" }
        );

        if let Some(midi) = midi {
            let on = e.is_press();

            let mut spin = true;

            while spin {
                match prod.push(Midi { note: midi, on }) {
                    Ok(()) => spin = false,
                    Err(PushError::Full(_)) => spin = true,
                }
            }
        };

        stdout.flush().unwrap();
    }

    execute!(stdout, PopKeyboardEnhancementFlags).unwrap();
    crossterm::terminal::disable_raw_mode().unwrap()
}
