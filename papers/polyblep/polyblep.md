# Perceptually Informed Synthesis of Bandlimited Classical Waveforms Using Integrated Polynomial Interpolation (Condensed)

Source paper: Valimaki, Pekonen, Nam, *J. Acoust. Soc. Am.* 131(1), 974-986 (2012), DOI: 10.1121/1.3651227.

## 1. What Problem the Paper Solves

Classical oscillator waveforms (saw, pulse, triangle) have discontinuities (or derivative discontinuities), so naive digital sampling creates strong aliasing.

The paper's goal is a waveform generator that is:

- perceptually alias-free,
- computationally cheap,
- practical for real-time synth use.

Their main idea is to start from a trivial sampled waveform and add a short correction around each discontinuity. The correction is a polynomial approximation of the ideal BLEP residual.

## 2. BLIT/BLEP Setup and Ideal Bandlimited Step

The classical waveforms are written as sums/integrals of unit steps.

Rectangular pulse (period \(T_0\), duty cycle \(P\)):

\[
r(t,P)=2\sum_{k=-\infty}^{\infty}\left[u(t-kT_0)-u\!\left(t-(k+P)T_0\right)\right]-1
\]

Saw:

\[
s(t)=1+\frac{2t}{T_0}-2\sum_{k=-\infty}^{\infty}u(t-kT_0)
\]

Triangle is an integral of a pulse waveform (equivalently uses ramp terms).

In BLIT/BLEP, ideal lowpass impulse response:

\[
h_{\mathrm{id}}(t)=a f_s\,\mathrm{sinc}(a f_s t), \quad \mathrm{sinc}(x)=\frac{\sin(\pi x)}{\pi x},\quad 0\le a\le 1
\]

The ideal BLEP is the integral of that impulse:

\[
h^{I}_{\mathrm{id}}(t)=\int_{-\infty}^{t} h_{\mathrm{id}}(\tau)\,d\tau
=\frac{1}{2}+\frac{1}{\pi}\,\mathrm{Si}(\pi a f_s t)
\]

where

\[
\mathrm{Si}(x)=\int_0^x \frac{\sin t}{t}\,dt
\]

So the ideal bandlimited step is exactly a shifted/scaled sine integral.

The correction used in BLEP synthesis is the residual:

\[
r_{\mathrm{BLEP}}(t)=h^{I}_{\mathrm{id}}(t)-u(t)
\]

For triangle synthesis, step correction alone is not enough; ramp terms require integrating once more:

\[
\int h^{I}_{\mathrm{id}}(t)\,dt
= t\,h^{I}_{\mathrm{id}}(t)+\frac{\cos(\pi a f_s t)}{\pi^2 a f_s}
\]

## 3. Practical Discontinuity Localization

The residual must be shifted to the exact discontinuity time (fractional-sample position).

Using a normalized phase/modulo counter, fractional delay is:

\[
d=\frac{p(n)}{f_0 T}
\]

where \(p(n)\) is phase value just after the discontinuity, \(f_0\) is fundamental frequency, \(T=1/f_s\).

For downward pulse discontinuity, subtract duty-cycle phase \(P\) before applying the same geometry. For triangle turning points, use \(P=0.5\).

## 4. PolyBLEP: Polynomial Approximation of BLEP

Instead of storing an oversampled BLEP table, approximate the ideal residual with integrated interpolation polynomials.

If \(h_L(n)\) is \(N\)-th order Lagrange interpolation kernel:

\[
h_L(n)=\prod_{\substack{k=0\\k\ne n}}^{N}\frac{D-k}{n-k}
\]

Integrated form:

\[
h^I_L(n)=\int h_L(n)\,dD + E_L(n)
\]

with constants \(E_L(n)\) chosen for continuity between polynomial pieces.

Subtract unit step to get residual pieces. If interpolation order is \(N\), the correction polynomial order is \(N+1\). The paper calls this PolyBLEP order \(N_I=N+1\).

The same construction is done with B-splines:

\[
b_0(x)=
\begin{cases}
1,& |x|\le 0.5\\
0,& \text{otherwise}
\end{cases},
\quad
b_N(x)=b_0(x)*b_{N-1}(x)
\]

and then integrate \(b_N\)-based interpolation pieces similarly.

### Key explicit residuals (from the paper)

Lagrange \(N_I=2\) (integrated linear interpolation, 2-sample correction, \(0\le d<1\)):

\[
r_{-1}(d)=\frac{d^2}{2},\qquad
r_{0}(d)=-\frac{d^2}{2}+d-\frac{1}{2}
\]

Lagrange \(N_I=4\) (4-sample correction):

\[
r_{-2}(d)=\frac{d^4}{24}-\frac{d^2}{12}
\]
\[
r_{-1}(d)=-\frac{d^4}{8}+\frac{d^3}{6}+\frac{d^2}{2}-\frac{1}{24}
\]
\[
r_{0}(d)=\frac{d^4}{8}-\frac{d^3}{3}-\frac{d^2}{4}+d-\frac{1}{2}
\]
\[
r_{1}(d)=-\frac{d^4}{24}+\frac{d^3}{6}-\frac{d^2}{6}+\frac{1}{24}
\]

B-spline \(N_I=4\):

\[
r_{-2}(d)=\frac{d^4}{24}
\]
\[
r_{-1}(d)=-\frac{d^4}{8}+\frac{d^3}{6}+\frac{d^2}{4}+\frac{d}{6}+\frac{1}{24}
\]
\[
r_{0}(d)=\frac{d^4}{8}-\frac{d^3}{3}+\frac{2d}{3}-\frac{1}{2}
\]
\[
r_{1}(d)=-\frac{d^4}{24}+\frac{d^3}{6}-\frac{d^2}{4}+\frac{d}{6}-\frac{1}{24}
\]

## 5. Spectral Interpretation

For B-splines, interpolation spectrum is:

\[
B_N(\omega)=\mathrm{sinc}^{N+1}\!\left(\frac{\omega}{2\pi}\right)
\]

So higher order gives steeper high-frequency decay (better alias suppression), but also attenuates wanted high harmonics; the paper compensates with a short FIR equalizer:

\[
H_{\mathrm{eq}}(z)=b_0+b_1 z^{-1}+b_0 z^{-2}
\]

(coefficients optimized per PolyBLEP order).

For Lagrange PolyBLEP residual envelope (listed in the paper):

- \(N_I=2:\ \mathrm{sinc}^2(\omega/2\pi)/\omega\)
- \(N_I=3:\ (1+\omega^2/8)\mathrm{sinc}^3(\omega/2\pi)/\omega\)
- \(N_I=4:\ (1+\omega^2/6)\mathrm{sinc}^4(\omega/2\pi)/\omega\)

## 6. Perceptual Evaluation Model

Instead of only raw spectrum plots, they use psychoacoustic masking.

Absolute threshold of hearing:

\[
T(f)=3.64\left(\frac{f}{1000}\right)^{-0.8}
-6.5\exp\!\left[-0.6\left(\frac{f}{1000}-3.3\right)^2\right]
+10^{-3}\left(\frac{f}{1000}\right)^4
\]

Masking spread function (Bark domain):

\[
S(L_M,\Delta z_b)=L_M+\left(-27+0.37\max(L_M-40,0)\,h(\Delta z_b)\right)|\Delta z_b|
\]

Alias is considered audible if it rises above the max of hearing threshold and masking threshold.

They also tested PEAQ and NMR. PEAQ behaved inconsistently for this task; NMR tracked subjective expectations better. In coding practice, NMR below about \(-10\) dB is often treated as artifact-free.

## 7. Main Quantitative Results (44.1 kHz sample rate, sawtooth)

Highest fundamental frequency that stays perceptually alias-free:

- LUT-BLEP \(K=4\): 358 Hz
- LUT-BLEP \(K=32\): 2036 Hz
- PolyBLEP \(N_I=2\): 2135 Hz
- Lagrange PolyBLEP \(N_I=3\): 3236 Hz
- B-spline PolyBLEP \(N_I=3\): 4591 Hz
- LUT-BLEP \(K=64\): 4595 Hz
- Lagrange PolyBLEP \(N_I=4\): 5134 Hz
- B-spline PolyBLEP \(N_I=4\): 7845 Hz

Interpretation:

- \(N_I=2\) is already enough for most musical range.
- Third-order B-spline and fourth-order Lagrange are alias-free over full piano range.
- Fourth-order B-spline remains alias-free about one octave above piano range.
- B-spline outperforms Lagrange at same order.

## 8. Computational Cost

Additional operations per period (beyond trivial oscillator), reported by the paper:

- PolyBLEP \(N_I=2\): 4 multiplications, 4 additions
- Lagrange PolyBLEP \(N_I=4\): 14 multiplications, 15 additions
- B-spline PolyBLEP \(N_I=4\): 13 multiplications, 15 additions

For LUT-BLEP with linear interpolation and correction length \(K\):

- table reads: \(2K\)
- multiplications: \(2K+1\)
- additions: \(3K\) (interpolation plus adding correction)

So for similar quality, PolyBLEP achieves much lower compute and memory traffic than long LUT residuals.

## 9. Bottom Line

The paper's core technical contribution is showing that:

1. The ideal BLEP step is a sine integral in closed form.
2. Integrated interpolation kernels (Lagrange/B-spline) produce short polynomial BLEP residuals.
3. These polynomial residuals give an excellent quality/CPU tradeoff.
4. The best method tested is fourth-order B-spline PolyBLEP (\(N_I=4\)): very low audible aliasing at low cost.
