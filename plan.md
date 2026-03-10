# Tempo DAW — Development Plan

## Core Feature Set

What an industry-grade DAW needs, broken down by engineering domain.

### Audio Engine
- **Audio graph**: DAG of processing nodes, topological sort, buffer management, compiled execution schedule
- **Transport**: Playhead, play/stop/pause/loop, BPM, time signatures, musical time (bars/beats) ↔ sample time conversion
- **Mixer**: Per-track volume/pan/mute/solo, master bus, aux sends/returns, bus routing
- **Plugin hosting**: VST3/CLAP/AU loading, parameter communication, plugin UI embedding
- **Latency compensation**: Plugin delay compensation (PDC) — pad shorter signal paths to match longest
- **Bounce/offline render**: Process the graph faster than realtime, write to file
- **Recording**: Audio input capture to disk, punch in/out
- **Disk streaming**: Read-ahead thread for large audio files, ring buffer to audio thread

### Sequencing & Timeline
- **MIDI sequencer**: Note events on a timeline, quantization, velocity
- **Audio clips**: Regions of audio files placed on the timeline, trimming, fades
- **Arrangement view**: Linear timeline with tracks and clips
- **Automation**: Parameter lanes (volume, pan, plugin params), breakpoint editing, curves
- **Musical time**: Tempo maps, time signature changes, beat grid

### Audio I/O & Processing
- **Audio file handling**: Load/decode WAV, MP3, FLAC, etc. Sample rate conversion. Channel count adaptation
- **Built-in instruments**: At minimum a basic synth (oscillators + filter + ADSR)
- **Built-in effects**: EQ, compressor, reverb, delay, gain, pan
- **Metering**: Peak/RMS meters, spectrum analyzer

### UI (gpui)
- **Track list / arrangement**: Horizontal timeline, vertical track stack
- **Piano roll**: Note grid, click to add/remove/resize notes, velocity editing
- **Mixer view**: Channel strips with faders, pan knobs, meters
- **Transport bar**: Play/stop/record buttons, BPM, time display, loop controls
- **Plugin windows**: Host plugin UIs or generic parameter editors
- **Automation lanes**: Inline with tracks, breakpoint editing
- **Waveform display**: Audio clip visualization
- **File browser**: Browse and preview audio files

### Project Management
- **Save/load**: Serialize project state (arrangement, mixer, plugin settings)
- **Undo/redo**: Command pattern, operation history
- **Copy/paste**: Clips, notes, automation

---

## Development Progression

Small achievable goals. Each milestone produces something tangible. Problems discovered along the way drive the next step.

### Phase 1 — First Sound from a Composable UI

**Goal**: A gpui window where you can place notes on a piano roll and hear them play back through the built-in synth.

1. **gpui window with a static piano roll grid**
   - Render a grid (pitch rows × time columns)
   - Click to toggle notes on/off
   - Store notes as a simple data structure (pitch, start, duration)

2. **Play button + basic transport**
   - Playhead advances through time at a fixed BPM
   - Convert beat position → sample position
   - Collect notes that fall within the current audio buffer's time range

3. **Synth triggered by piano roll**
   - Feed note events to the synth on the audio thread (via ring buffer)
   - Hear the notes you placed. This is the first "I made a DAW" moment.

### Phase 2 — Multiple Tracks + Mixing

**Goal**: More than one track, each with its own synth instance, mixed together.

4. **Second track with independent piano roll**
   - Duplicate the track/synth setup
   - Each track has its own note data and synth instance

5. **Summing + per-track gain**
   - Mix track outputs together
   - Per-track volume slider in the UI
   - This is where a simple audio graph starts to emerge naturally

6. **Mute/solo**
   - Per-track mute and solo buttons
   - Solo logic: if any track is soloed, only soloed tracks are audible

### Phase 3 — Real Audio Graph + Transport

**Goal**: Refactor the ad-hoc mixing into a proper audio graph. Flesh out the transport.

7. **Audio graph abstraction**
   - Node trait, compiled schedule, buffer pool
   - Wrap synths and mixer as graph nodes
   - Motivated by the mess of Phase 2 — now there's a clear reason to build it

8. **Transport improvements**
   - Loop regions (start/end markers)
   - Stop/reset playhead
   - Tempo control in UI

9. **Track as a graph concept**
   - Each track is a chain of nodes: instrument → effects → track output
   - Track outputs feed into a master bus node

### Phase 4 — Audio Clips + WAV Playback

**Goal**: Play audio files on the timeline alongside MIDI tracks.

10. **Audio track type**
    - Load a WAV file, place it on the timeline as a clip
    - Disk streaming or preload into memory (start with preload, add streaming later)

11. **Waveform display**
    - Render audio waveforms in the arrangement view
    - Waveform mipmap for zoom levels

12. **Clip editing basics**
    - Move clips on the timeline
    - Trim clip start/end
    - Multiple clips per track

### Phase 5 — Effects + Plugin Hosting

**Goal**: Insert effects on tracks. Start with built-in, then host external plugins.

13. **Built-in effects as graph nodes**
    - EQ, delay, reverb, compressor
    - Insert on a track's node chain
    - UI for effect parameters

14. **Plugin hosting (CLAP/VST3)**
    - Load external plugins
    - Route audio through them as graph nodes
    - Host plugin UIs or provide generic param editor

15. **Latency compensation**
    - Now that plugins are in the graph, some introduce latency
    - Implement PDC across the graph

### Phase 6 — Automation + Recording

**Goal**: Automate parameters over time. Record audio input.

16. **Automation lanes**
    - Per-parameter automation data (breakpoints on timeline)
    - Apply automation values per audio block
    - UI for drawing automation curves

17. **Audio recording**
    - Capture device input to a buffer/file
    - Write to disk in a non-realtime thread
    - Punch in/out

### Phase 7 — Polish + Production Features

18. **Bounce/offline render** — export project to WAV/MP3
19. **Save/load projects** — serialize all state
20. **Undo/redo** — command history
21. **Metering** — peak/RMS meters on tracks and master
22. **Sends/returns** — aux bus routing
23. **MIDI input** — external MIDI controller support
