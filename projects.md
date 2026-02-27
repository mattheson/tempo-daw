# Audio Engine Learning Projects

Hands-on projects building toward DAW engine fundamentals.

## Sine Wave Synth
- [x] Generate a fixed-frequency sine wave
- [x] Output to audio device via cpal
- [x] Understand the realtime audio callback model

## Waveform Generation
- [ ] Square wave (sign of sine, or threshold-based)
- [ ] Sawtooth wave
- [ ] Triangle wave
- [ ] Mix/switch between waveforms

## Wavetable Oscillator
- [ ] Precompute a single-cycle waveform into a table
- [ ] Read from table using phase accumulator
- [ ] Interpolation between table entries (linear, then try cubic)
- [ ] Swap tables to switch waveforms (sine, square, saw, custom)
- [ ] Compare CPU usage vs computing sin() per sample

## ADSR Envelope
- [ ] Implement attack/decay/sustain/release state machine
- [ ] Apply envelope to oscillator amplitude
- [ ] Trigger and release via keyboard/stdin

## Playable Synth
- [ ] Map keyboard or MIDI input to note frequencies
- [ ] Polyphony (multiple simultaneous notes)
- [ ] Note on / note off handling

## Low-Pass Filter
- [ ] Implement a basic one-pole low-pass filter
- [ ] Cutoff frequency control
- [ ] Resonance (second-order filter)

## Subtractive Synth
- [ ] Chain: oscillator → filter → envelope → output
- [ ] Filter envelope (cutoff changes over time)
- [ ] Combine previous oscillator, filter, and envelope projects

## WAV File Playback
- [ ] Parse/decode WAV files
- [ ] Stream audio data to output
- [ ] Handle different sample rates and channel counts
- [ ] Seeking (jump to position)

## Multi-Track Mixer
- [ ] Play multiple WAV files simultaneously
- [ ] Per-track volume and pan
- [ ] Buffer summing
- [ ] Clipping protection

## Sequencer
- [ ] BPM-based timing (beat grid)
- [ ] Musical time ↔ sample time conversion
- [ ] Trigger synth notes on a beat grid
- [ ] Transport: play, stop, loop

## Delay Effect
- [ ] Circular buffer implementation
- [ ] Read/write heads with offset
- [ ] Feedback control
- [ ] Process audio in-place

## FM Synthesis
- [ ] Modulator → carrier frequency modulation
- [ ] Modulation index and ratio controls
- [ ] Multiple operators

## Chorus / Flanger / Phaser
- [ ] Modulated delay lines
- [ ] LFO applied to effect parameters
- [ ] Allpass filters (phaser)

## Distortion / Waveshaping
- [ ] Transfer functions and nonlinear processing
- [ ] Oversampling to avoid aliasing

## Compressor / Limiter
- [ ] Envelope following
- [ ] Gain reduction with attack/release
- [ ] Sidechain input

## Parametric EQ
- [ ] Biquad filter design
- [ ] Peaking, shelving, bandpass filter types
- [ ] Filter cascading (multi-band)

## Reverb
- [ ] Schroeder reverb (comb + allpass filters)
- [ ] Feedback delay networks
- [ ] Convolution reverb (impulse responses)

## FFT Spectrum Analyzer
- [ ] FFT fundamentals and windowing
- [ ] Frequency domain visualization
- [ ] Directly useful for DAW UI (spectrograms, analyzers)

## Audio Graph / Signal Routing
- [ ] Topological sort for processing order
- [ ] Buffer management between nodes
- [ ] Core abstraction of a DAW mixer and modular system

## Sample Rate Conversion / Resampling
- [ ] Linear and cubic interpolation
- [ ] Sinc interpolation
- [ ] Anti-aliasing filters

## Karplus-Strong String Synthesis
- [ ] Physical modeling approach
- [ ] Feedback delay with filtering
- [ ] Simple but produces realistic plucked string sounds

## Lock-Free Communication
- [ ] Ring buffer between threads
- [ ] Send parameter changes from main thread to audio thread
- [ ] No mutexes, no allocations on audio thread
- [ ] Foundation for DAW UI ↔ engine communication
