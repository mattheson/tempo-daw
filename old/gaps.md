# Knowledge Gaps

## Integration & the Frequency Domain

**Gap**: Understanding why integrating a band-limited signal produces a band-limited result — specifically, why integrating a band-limited square wave yields a band-limited triangle wave without introducing new frequencies. More broadly, building confidence with the relationship between time-domain operations (integration, differentiation) and their frequency-domain effects.

**Context**: Came up while implementing polyBLAMP for triangle wave antialiasing. The `4 * dt` scaling factor didn't click because the derivation relies on: triangle = integral of square, so band-limited triangle = integral of band-limited square, so polyBLAMP correction = integral of polyBLEP correction.

**What didn't click**:
- "band-limited triangle = integral of band-limited square" — couldn't say this with mathematical confidence
- The `4 * dt` scaling: `4` comes from the triangle's derivative being a ±4 square wave, `dt` comes from discrete integration. Knowing the derivation requires understanding the triangle↔square integral relationship.

**Exercises**:
1. On paper: draw a square wave (amplitude ±1), compute the running integral by accumulating area visually. See the triangle emerge.
2. On paper: integrate `sin(ωt)` where ω = 2πf. Confirm the result is the same frequency, just scaled and phase-shifted. This is the proof that integration can't create new frequencies for a single sinusoid.
3. Extend exercise 2: since any periodic signal is a sum of sinusoids (Fourier series), and integration is linear (integral of a sum = sum of integrals), reason about why integrating a band-limited signal can't introduce new frequencies.
4. On paper: write the triangle wave as a piecewise function in normalized phase `t ∈ [0, 1)`. Take the derivative. Confirm it's a ±4 square wave.
5. Stretch goal: apply polyBLEP correction to the ±4 square wave symbolically, then integrate back. See the `4 * dt * polyBLAMP(t)` correction fall out.

## One-Pole Low-Pass Filter Math

**Gap**: Understanding the derivation of the one-pole low-pass filter coefficient `alpha = 1 - e^(-2π*fc/sr)`. More broadly, understanding how analog filter circuits (RC filters) get discretized into per-sample digital operations.

**Context**: Came up while implementing a one-pole low-pass filter. The filter itself is simple (`output = prev + alpha * (input - prev)`) but the relationship between cutoff frequency and alpha comes from discretizing an analog RC circuit.

**What to understand**:
- An RC circuit's voltage follows `e^(-t/RC)` — exponential decay with time constant RC
- The cutoff frequency of an RC filter is `fc = 1 / (2π * RC)`, so `RC = 1 / (2π * fc)`
- Discretization: how much does the circuit decay in one sample period `dt = 1/sr`? That gives `decay = e^(-2π*fc/sr)`
- `alpha = 1 - decay` = how much new input to let in per sample
- The 2π comes from the fc↔RC relationship, not from Euler's formula
- This is foundational for understanding more complex filter designs (biquads, resonance, etc.)

**Exercises**:
1. Review RC circuit basics: what is a time constant, why does voltage follow an exponential curve
2. Derive `alpha = 1 - e^(-2π*fc/sr)` from the RC time constant and sample rate
3. Plot alpha vs cutoff frequency for a fixed sample rate — observe the nonlinear relationship
4. Explore: what happens to alpha as fc approaches sr/2 (Nyquist)? As fc approaches 0?

## Atomic Memory Orderings

**Gap**: Understanding when to use Relaxed, Release/Acquire, and SeqCst memory orderings. Currently using the correct orderings in the SPSC ring buffer by following the pattern (Release when advancing your own index, Acquire when reading the other's), but without deep understanding of *why* these are correct or what could go wrong with weaker orderings.

**Context**: Came up while implementing the SPSC ring buffer. The ordering rules were applied as a recipe rather than from first principles.

**What to understand**:
- What "reordering" actually means — compiler and CPU can both reorder memory operations
- Relaxed: only guarantees atomicity, no ordering constraints. Why is it safe for reading your *own* index?
- Release: all prior writes become visible to a thread that Acquires the same atomic. Why the producer must Release after writing data to the buffer slot
- Acquire: sees all writes that happened before the matching Release. Why the consumer must Acquire before reading the buffer slot
- SeqCst: total global ordering across all threads. When is this actually needed vs Release/Acquire?
- The "happens-before" relationship and how Release/Acquire creates it

**Exercises**:
1. Draw a timeline diagram: two threads, show how reordering without Release/Acquire could cause the consumer to read an uninitialized slot
2. Trace through the SPSC push/pop with the orderings removed (all Relaxed) — identify the specific failure scenario
3. Research: find a real-world example where SeqCst is necessary and Release/Acquire isn't sufficient
4. Read the Rustonomicon section on atomics and the `std::sync::atomic` docs

## Testing Lock-Free Data Structures

**Gap**: How to test and gain confidence that the SPSC ring buffer implementation is correct. Lock-free code can have subtle bugs that only manifest under specific timing/interleaving conditions.

**Context**: The SPSC ring buffer passes a basic 10,000-element test, but that doesn't prove correctness under all conditions.

**What to explore**:
- Stress testing: run millions of operations across threads, verify no data loss or corruption
- Loom (Rust crate): model checker that explores all possible thread interleavings — can find bugs that stress tests miss
- Miri: Rust's undefined behavior detector, can catch data races and invalid memory access
- Property-based testing: generate random sequences of push/pop operations and verify invariants hold
- Key invariants to verify: no data loss, no duplication, FIFO ordering preserved, no reads of uninitialized data

**Exercises**:
1. Write a stress test: producer sends 0..N, consumer collects all values, verify the received sequence is exactly 0..N in order
2. Vary buffer sizes (tiny like 2, and large like 1024) — edge cases around wrapping
3. Try running the ring buffer under Miri (`cargo +nightly miri run`) — see if it catches any UB
4. Research Loom and how it exhaustively tests atomic orderings
