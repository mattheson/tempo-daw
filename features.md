# Tempo — Features

Living document. Features are roughly ordered by priority within each section.
Checked items are implemented, unchecked are planned.

---

## Arrangement View (Core Focus)

The primary workspace. Iterated on continuously.

- [ ] Track lanes with clip regions
- [ ] Timeline with beat/bar ruler
- [ ] Horizontal/vertical scrolling
- [ ] Zoom (horizontal time zoom, vertical track height)
- [ ] Snap to grid (bar, beat, subdivision, triplet, off)
- [ ] Clip operations: move, resize, split, duplicate, delete
- [ ] Clip crossfades
- [ ] Multi-select and group operations
- [ ] Track reordering (drag)
- [ ] Track types: audio, MIDI, bus/aux, master
- [ ] Loop region / punch in-out markers
- [ ] Markers and labels
- [ ] Time signature and tempo changes on timeline
- [ ] Track grouping / folders
- [ ] Track freeze / bounce in place
- [ ] Color coding (tracks and clips)

## Transport

- [ ] Play / stop / record
- [ ] Loop mode
- [ ] Metronome with configurable sound
- [ ] BPM control (tap tempo, manual entry)
- [ ] Time signature support
- [ ] Timeline position display (bars+beats, minutes+seconds)
- [ ] Pre-roll / count-in

## Audio Engine

- [ ] Multi-track playback
- [ ] Audio recording (mono, stereo)
- [ ] Low-latency I/O (CoreAudio first, then cross-platform)
- [ ] Sample rate / buffer size configuration
- [ ] Mixer summing and routing
- [ ] Insert effect chains per track
- [ ] Send / return buses
- [ ] Master bus processing
- [ ] Latency compensation (PDC)
- [ ] Bounce / export (WAV, FLAC, MP3, stems)
- [ ] Offline rendering (faster than realtime)
- [ ] Sidechain routing
- [ ] Multi-output instrument support

## Plugin Hosting

Support all major formats. CLAP is the most Rust-friendly but VST3 and AU
are non-negotiable for adoption.

- [ ] CLAP hosting
- [ ] VST3 hosting
- [ ] Audio Units (AU) hosting (macOS)
- [ ] Plugin scanning and management
- [ ] Plugin parameter exposure (for automation and scripting)
- [ ] Plugin state save/restore
- [ ] Plugin UI hosting (native windows)
- [ ] Plugin delay compensation

## MIDI

- [ ] MIDI recording and playback
- [ ] MIDI input from hardware controllers
- [ ] MIDI routing between tracks
- [ ] MIDI learn (map CC to parameters)
- [ ] MPE support
- [ ] Per-note expressions (CLAP)

## Piano Roll

Taking inspiration from FL Studio's piano roll.

- [ ] Note editing (draw, move, resize, delete)
- [ ] Velocity editing
- [ ] Quantization (with strength and humanize)
- [ ] Note preview on click/hover
- [ ] Scale highlighting / snap to scale
- [ ] Chord detection and tools
- [ ] Slide notes / portamento
- [ ] Ghost notes (notes from other tracks dimmed in background)
- [ ] Step sequencer mode
- [ ] Multiple selection tools (draw, select, slice, paint)
- [ ] Zoom and scroll (independent from arrangement)

## Mixing

- [ ] Channel strips: volume fader, pan, mute, solo
- [ ] Metering (peak, RMS, LUFS)
- [ ] Mixer view (separate panel or window)
- [ ] Bus / aux routing
- [ ] Pre/post fader send controls
- [ ] Mixer undo

## Automation

- [ ] Automation lanes per track
- [ ] Automatable parameters: volume, pan, plugin params
- [ ] Automation modes: read, write, touch, latch
- [ ] Curve types: linear, bezier, stepped
- [ ] Automation clip support (reusable patterns)

## Browser

High priority — a great browser is essential for workflow.

- [ ] File browser panel (samples, presets, projects)
- [ ] Folder bookmarks / favorites
- [ ] Audio preview (click to audition)
- [ ] Search with filtering
- [ ] Tag / metadata support
- [ ] Drag-and-drop from browser to arrangement
- [ ] Plugin preset browser
- [ ] Recent files

## Editing

- [ ] Undo / redo (unlimited history)
- [ ] Copy / paste / cut
- [ ] Duplicate
- [ ] Time stretch
- [ ] Pitch shift
- [ ] Normalize, reverse, fade
- [ ] Sample editor (zoom into waveform, set loop points)
- [ ] Comping (multi-take recording with comp lanes) — later priority

---

## Differentiators

Features that set Tempo apart from existing DAWs.

### Customizability

- [ ] Theming: full color scheme customization
- [ ] Font customization
- [ ] Panel layout: rearrangeable, dockable, floatable, tearable to other monitors
- [ ] Keybinding system: every operation is a bindable action
- [ ] Custom toolbar configuration
- [ ] Workspace presets (save/restore layouts)

### Scripting & Extensibility

- [ ] Action system: every DAW operation is a named, invocable action
- [ ] Command palette (search and execute any action)
- [ ] Scripting API (language TBD: Lua, Python, WASM, or custom)
- [ ] Extension/plugin system for UI and workflow tools
- [ ] Modular stock plugin system (users can build their own)
- [ ] Headless mode (run DAW engine without UI for scripting/automation)

### Version Control & Collaboration

Design details TBD. Focus on getting a functional DAW first.

- [ ] Diffable project format (structured, not monolithic binary)
- [ ] Project branching (experiment with arrangements without duplicating)
- [ ] Collaboration tools
- [ ] Project history / snapshots

---

## Non-Functional Goals

- 120fps UI target (GPUI / GPU-accelerated)
- Sub-10ms audio latency
- No allocation on audio thread
- macOS first, then cross-platform (Windows, Linux)
- Fast startup time
- Reasonable memory footprint
