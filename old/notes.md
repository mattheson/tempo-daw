# Notes

## Feb 26, 2026

### Audio Engine
- The OS audio subsystem owns the realtime thread and calls your callback — this is true across macOS (CoreAudio), Windows (WASAPI), and Linux (JACK/ALSA/PipeWire)
- `cpal` spawns the audio thread and starts it with `.play()` — neither `build_output_stream` nor `play` blocks the main thread
- cpal's `Stream` has a `Drop` impl that stops the audio stream — if the stream goes out of scope, audio dies. Must keep the `Stream` alive (e.g. bind it in `main`) for the duration you want audio
- Realtime thread rules: no malloc, no locks, no disk I/O, no blocking syscalls
- Plugin latency is deterministic — plugins report exact sample count, not an average. Engine computes max latency path through the audio graph and pads shorter paths to match
- DAW audio engine components: audio graph (DAG of tracks/buses), transport (playhead), timeline/sequencer, disk streaming (read-ahead thread), plugin host, latency compensation, mixer, automation, recording, bounce/offline render, lock-free thread communication

### Digital Audio Fundamentals
- Digital audio = list of numbers, hardware converts to speaker movement at fixed rate
- Sample rate is resolution — 48kHz means 48000 values per second
- A 440Hz sine wave gets ~109 samples per cycle (48000/440)
- Phase delta = fraction of a full cycle to advance per sample, in radians: `(2π * freq) / sample_rate`
- Amplitude is speaker displacement: 1.0 = full out, -1.0 = full in, 0.0 = rest
- Nyquist limit: can only represent frequencies below half the sample rate
- All sound is sine waves stacked (Fourier analysis)
- Gibbs phenomenon: Fourier series overshoots ~9% at discontinuities (square wave edges), never goes away no matter how many harmonics — relevant to band-limited synthesis
- Interleaved audio buffers: `[L, R, L, R, ...]` — use `chunks_mut(channels)` to iterate per-frame
- Naive square wave synthesis: aliasing is subtle at low frequencies but obvious at high (5-10kHz+). PolyBLEP smooths the 1-2 samples around each transition to reduce aliasing
- Phase range is arbitrary — 0 to 2π is convenient for sine waves but a square wave only does a threshold check, so 0 to 1 works fine. Keep consistent if oscillator switches waveforms
- Phase polarity (starting high vs low) is inaudible for a single oscillator, only matters when mixing multiple signals

### ADSR Envelope
- State machine with four stages: Attack (0→1), Decay (1→sustain), Sustain (hold at level), Release (current→0)
- Sustain is a level, not a duration — holds as long as the key is held
- Release must be triggerable from any stage (attack, decay, sustain) — capture the current amplitude at the moment of release to avoid clicks
- Linear curves sound mechanical. Exponential curves modeled after RC circuits (capacitor charge/discharge) sound more natural
- Raw `exp(-t/c)` never reaches 0 — normalize with `(exp(-t/c) - exp(-k)) / (1 - exp(-k))` where k controls steepness
- Curve shape varies between synths: logarithmic attack (slow start, fast finish) vs exponential attack (fast start, slow finish) — neither is "correct", just different feel
- TODO: experiment with different curve shapes and a configurable steepness parameter

### Performance
- TODO: benchmark `f32::sin()` vs wavetable lookup + linear interpolation. sin() uses libm polynomial approximation (~10-20 cycles), wavetable is array read + interpolation (~2-5 cycles). Real advantage of wavetables is any waveform costs the same as sine.

### DSP Concepts
- Wavetables: precomputed single-cycle waveforms read via phase accumulator with interpolation, avoids computing sin() per sample. How most real synths work
- Bandwidth: the range of frequencies a signal contains. "Band-limited" means the signal has no content above a hard ceiling (Nyquist). A naive square wave has infinite bandwidth; a band-limited one stops at Nyquist.

### PolyBLEP
- Polynomial Band-Limited Step — cheap approximation of ideal BLEP. Paper: Välimäki & Pekonen, 2012
- All aliasing in classic waveforms comes from discontinuities (instant jumps). The flat parts have zero bandwidth
- Ideal BLEP: convolve the step with a sinc function (ideal low-pass impulse response). Result is the perfect band-limited step. Impractical because sinc is infinitely long
- BLEP residual = ideal band-limited step minus naive step. Represents the correction needed
- PolyBLEP approximates the BLEP residual with a short polynomial (2-4 samples). Works because the sinc function's energy is concentrated near its center — the far-away ripples are tiny
- The polyblep function handles one transition at phase 0. Two branches:
  - `t < dt`: sample just after the transition — pulls output back toward where it came from
  - `t > 1 - dt`: sample just before the transition — pushes output toward where it's going
  - Everything else: returns 0 (no correction needed)
- Applying to a square wave: add polyblep at rising edges, subtract at falling edges. The rule is "always pull toward the midpoint of the transition"
- `dt` = phase increment per sample (frequency / sample_rate). Determines correction width. At 440Hz/48kHz, dt ≈ 0.009 — correction touches ~1 sample per side
- N_I=2 (2-sample) is enough for most of the musical range. N_I=4 (4-sample) covers the full piano range. B-spline outperforms Lagrange at same order
- Exaggerating dt in visualization causes the correction to bleed into flat regions — acts like a bad low-pass filter. Only works correctly at small dt values
- Classical waveforms in the paper are expressed as sums of unit step functions u(t). u(t) = 0 for t<0, 1 for t≥0. Band-limit the step → band-limit the whole waveform
- The infinite summation in the paper's equations just tiles a single pulse across all time (makes it periodic). In code, a modulo/phase accumulator does the same thing
- Offline rendering (generating WAV files without realtime) can be easier to debug than realtime — consider as a learning approach

### PolyBLAMP
- Polynomial Band-Limited rAMP — corrects discontinuities in the derivative (slope changes), not the signal itself. Paper: Esqueda, Pöntynen, Parker & Välimäki, DAFx 2016 ("Rounding Corners with BLAMP")
- Triangle waves are continuous (no jumps in value) but have instant slope changes at the corners — these produce aliasing
- BLAMP is the integral of BLEP, so the polyBLAMP correction polynomial is the integral of the polyBLEP polynomial. Same structure (two branches around the discontinuity, 0 elsewhere) but one degree higher: `±(1/3)t³` vs polyBLEP's quadratic
- Smoothness determines harmonic rolloff rate: step discontinuity (0th derivative) → 1/n, slope discontinuity (1st derivative) → 1/n², curvature (2nd) → 1/n³, sine (infinitely smooth) → single harmonic
- Triangle aliasing is much weaker than square/saw because of the faster 1/n² rolloff — difference between naive and polyBLAMP triangle is subtle, need high frequencies to hear it
- Not widely used in practice — most synths use wavetables (precomputed band-limited versions), oversampling, or integrate a polyBLEP square wave to get a band-limited triangle instead
- Reference impl: [martinfinke/PolyBLEP](https://github.com/martinfinke/PolyBLEP/blob/master/PolyBLEP.cpp) includes a `blamp()` function and triangle wave using it
- TODO: revisit the math more carefully — work through integrating polyBLEP → polyBLAMP by hand to build better intuition for the scaling factor (`4 * dt`)

### Delay Effect
- Circular buffer (ring buffer) with read/write heads
- Write head advances by 1 each sample, wraps with modulo
- Read head = write head minus delay offset (in samples: `delay_time_seconds * sample_rate`)
- Feedback: mix the delayed output back into what gets written — `buffer[write] = input + delayed * feedback`
- Feedback of 0 = single echo, approaching 1.0 = echoes barely decay (careful with ears)
- Wet/dry mix: blend original and delayed signal
- Very short delay times (~1-20ms) produce flanging/chorus effects rather than distinct echoes

### Karplus-Strong
- Physical modeling of a plucked string using delay + filter
- Fill a short buffer with random noise (the "pluck"), length = sample_rate / freq
- Each sample: average with neighbor `(sample[n] + sample[n-1]) / 2` (crude low-pass filter)
- High harmonics decay faster each lap through the buffer, sound goes from noisy to tonal to silence — like a real string
- Delay line = string, filter = energy loss at bridge, noise = finger pluck

### Low-Pass Filter
- One-pole filter: `output = prev + alpha * (input - prev)`
- Alpha controls cutoff: 0 = blocks everything, 1 = passes everything
- Alpha from frequency: `alpha = 1 - e^(-2π * fc / sr)` — derived from discretizing an analog RC circuit
- The 2π comes from `fc = 1/(2πRC)`, not from Euler's formula
- Nonlinear relationship between alpha and cutoff frequency

### WAV File I/O
- Using symphonia for decoding — handles WAV, MP3, FLAC, OGG, etc.
- Flow: open file → MediaSourceStream → probe/format reader → decoder → SampleBuffer
- Packets are encoded data, decoder turns them into audio buffers, SampleBuffer converts to interleaved f32
- Track metadata (sample rate, channels, bit depth) available on `track.codec_params`
- Must handle sample rate conversion if file SR ≠ output SR (same problem as wavetable interpolation — fractional index + lerp)
- Must handle channel count differences (stereo WAV = interleaved [L, R, L, R...])

### Lock-Free Communication
- Audio thread must never block, never allocate, never wait
- **Atomics**: simple latest-value params (volume, freq). Use AtomicU32 + f32::to_bits/from_bits for floats
- **SPSC ring buffer**: one writer, one reader, two atomic indices. The workhorse for events (note on/off), disk streaming, FFT data
- **Triple buffer**: three buffers + atomic swap. Producer never blocks, consumer always gets latest complete snapshot. Good for large data (FFT frames)
- **Memory ordering**: Relaxed (just atomicity), Release/Acquire (the main pair — writer Release ensures writes visible, reader Acquire sees them), SeqCst (strongest, rarely needed)
- **DAW communication patterns**: UI→Audio (atomics for knobs, ring buffer for events), Audio→UI (ring buffer or triple buffer for meters/FFT), Disk→Audio (ring buffer with read-ahead thread)
- Rust crates: `rtrb` (realtime SPSC ring buffer), `atomic_float`

### Resources

#### Learning Paths
- [Awesome Audio DSP (BillyDM)](https://github.com/BillyDM/awesome-audio-dsp) — best meta-resource, curated by author of Meadowlark (Rust DAW)
- [pbat.ch audio programming recipe](https://pbat.ch/wiki/audio_programming_recipe/) — opinionated learning path, recommends offline-first
- [DSP for Audio Programming](https://www.dspforaudioprogramming.com/) — free course for audio software DSP
- [The Audio Programmer](https://www.theaudioprogrammer.com/) — community of 40k+, tutorials, Discord

#### Rust-Specific
- [rust.audio](https://rust.audio/) — central hub for Rust audio dev
- [WolfSound wavetable synth in Rust](https://thewolfsound.com/sound-synthesis/wavetable-synth-in-rust/) — self-contained tutorial
- [Wavetable synth with Rust + WASM + WebAudio (Casey Primozic)](https://cprimozic.net/blog/buliding-a-wavetable-synthesizer-with-rust-wasm-and-webaudio/)
- [FunDSP](https://github.com/SamiPerttu/fundsp) — audio synthesis library with algebraic graph notation
- [DSP in Rust (pbat.ch)](https://pbat.ch/brain/rust_dsp/)

#### Realtime / Lock-Free
- [Ross Bencina — Real-time audio programming 101](http://www.rossbencina.com/code/real-time-audio-programming-101-time-waits-for-nothing) — canonical article
- [Ross Bencina — Interfacing Real-Time Audio and File I/O](http://www.rossbencina.com/code/interfacing-real-time-audio-and-file-io)
- [Using locks in real-time audio processing (timur.audio)](https://timur.audio/using-locks-in-real-time-audio-processing-safely)
- [Wait-Free Programming From Scratch (Jatin Chowdhury)](https://jatinchowdhury18.medium.com/wait-free-programming-from-scratch-5ac6a65c23c4)

#### Books
- Think DSP (Allen B. Downey) — free, Python-based, gentle math
- The Scientist and Engineer's Guide to DSP (Steven W. Smith) — free, thorough
- Designing Software Synthesizer Plugins in C++ (Will Pirkle) — the standard recommendation for synth dev
- Musimathics I & II (Gareth Loy) — mathematical foundations of music and sound

#### PolyBLEP
- [Martin Finke's PolyBLEP tutorial](https://www.martin-finke.de/articles/audio-plugins-018-polyblep-oscillator/)
- [Metafunction — All About Digital Oscillators Part 2](https://www.metafunction.co.uk/post/all-about-digital-oscillators-part-2-blits-bleps)
