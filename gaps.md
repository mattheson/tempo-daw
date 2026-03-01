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
