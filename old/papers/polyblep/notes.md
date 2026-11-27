# PolyBLEP Paper Notes

## Unit Step Function (Heaviside)

`u(t)` — the simplest building block in the paper.

- `u(t) = 0` when `t < 0`
- `u(t) = 1` when `t ≥ 0`

Just a function that's "off" then "on" at a single point.

Classical waveforms (square, saw, triangle) are all constructed from sums of shifted unit steps. A rectangular pulse is a step up minus a step down, repeated every period. This is why band-limiting the step function (BLEP) band-limits the entire waveform.
