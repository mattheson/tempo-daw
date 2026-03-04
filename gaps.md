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
