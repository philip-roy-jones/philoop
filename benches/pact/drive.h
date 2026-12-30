// Eight-phase stereo waveshaper with a 256-tap Blackman-windowed sinc on
// each side of the nonlinear stage. The cutoff is 0.45 times the input rate.
static constexpr unsigned PHASES = 8, TAPS = 32, LENGTH = PHASES * TAPS;
// Mirrored histories keep the FIR reads contiguous across the ring boundary.
static constexpr unsigned CHANNEL_WORDS = 2 * (TAPS + LENGTH);
static constexpr unsigned STATE_FLOATS = 2 * CHANNEL_WORDS + 1;

// Evaluate sin(pi*x) at compile time without importing a math library.
static constexpr double drive_sin_pi(double x) {
    x -= 2.0 * int(x / 2.0);
    if (x > 1.5) x -= 2.0;
    else if (x > 0.5) x = 1.0 - x;
    x *= 3.141592653589793;
    double term = x, sum = x;
    for (int i = 2; i <= 18; i += 2) {
        term *= -x * x / (i * (i + 1));
        sum += term;
    }
    return sum;
}

struct DriveFilter {
    float h[LENGTH];
    constexpr DriveFilter() : h{} {
        for (unsigned i = 0; i < LENGTH / 2; ++i) {
            const double d = (LENGTH - 1) * 0.5 - i;
            const double w = drive_sin_pi((i + 0.5) / LENGTH);
            const double window = w * w * (0.36 + 0.64 * w * w);
            h[i] = h[LENGTH - 1 - i] = float(window * drive_sin_pi(0.9 * d / PHASES) / d);
        }
        // Each interpolation phase has unity DC gain.
        for (unsigned p = 0; p < PHASES; ++p) {
            double gain = 0;
            for (unsigned i = p; i < LENGTH; i += PHASES) gain += h[i];
            for (unsigned i = p; i < LENGTH; i += PHASES) h[i] = float(h[i] / gain);
        }
    }
};
static constexpr DriveFilter filter{};

#if PACKED_DSP
using Lanes = Pack;
#else
using Lanes = float;
#endif

static inline Lanes read_phases(const float *p) {
    Lanes value;
    __builtin_memcpy(&value, p, sizeof(value));
    return value;
}

static inline Lanes saturate(Lanes x) {
    x = x < -3.0f ? -3.0f : x;
    x = x > 3.0f ? 3.0f : x;
    const Lanes square = x * x;
    return x * (27.0f + square) / (27.0f + 9.0f * square);
}

static void init(float *s, double) {
    for (unsigned i = 0; i < STATE_FLOATS; ++i) s[i] = 0;
}

static void process(float *s, const float *in, float *out, uint32_t n) {
    const unsigned start = unsigned(s[STATE_FLOATS - 1]);
    for (unsigned c = 0; c < 2; ++c) {
        float *dry = s + c * CHANNEL_WORDS;
        float *wet = dry + 2 * TAPS;
        for (uint32_t i = 0; i < n; ++i) {
            const unsigned head = (start + i) % TAPS;
            dry[head] = dry[head + TAPS] = in[c * n + i];
            float partial[PHASES];
            for (unsigned p = 0; p < PHASES; p += sizeof(Lanes) / sizeof(float)) {
                Lanes up{};
#if UNROLL_DSP
#pragma clang loop unroll_count(8)
#endif
                for (unsigned k = 0; k < TAPS; ++k)
                    up += read_phases(filter.h + PHASES * k + p) * dry[head + TAPS - k];
                const Lanes shaped = saturate(4.0f * up);
                __builtin_memcpy(wet + PHASES * head + p, &shaped, sizeof(shaped));
                __builtin_memcpy(wet + LENGTH + PHASES * head + p, &shaped, sizeof(shaped));

                // FIR symmetry lets us reuse the coefficients in ascending
                // order by reading the shaped history oldest first. Sample
                // phase 7 of the decimator for exactly 31 frames of latency.
                Lanes down{};
#if UNROLL_DSP
#pragma clang loop unroll_count(8)
#endif
                for (unsigned k = 0; k < TAPS; ++k) {
                    const unsigned j = head + 1 + k;
                    down += read_phases(filter.h + PHASES * k + p) * read_phases(wet + PHASES * j + p);
                }
                __builtin_memcpy(partial + p, &down, sizeof(down));
            }
            float sum = 0;
            for (float v : partial) sum += v;
            out[c * n + i] = sum / PHASES;
        }
    }
    s[STATE_FLOATS - 1] = float((start + n) % TAPS);
}

#ifndef __wasm__
static bool validate() {
    float s[STATE_FLOATS], in[256]{}, out[256];
    init(s, 48000.0);
    in[0] = 0.25f;
    process(s, in, out, 128);
    if (!(out[31] > 0.5f)) return false;
    for (unsigned i = 0; i < 128; ++i) {
        if (out[128 + i] != 0.0f || (i > 62 && out[i] != 0.0f)) return false;
        if (i != 31 && !(out[i] < out[31] && out[i] > -out[31])) return false;
    }
    for (unsigned i = 0; i < 128; ++i) {
        in[i] = 0.25f;
        in[128 + i] = -1.0f;
    }
    process(s, in, out, 128);
    // Saturation at +1 is 7/9, and the negative channel clips at -1.
    return out[127] > 0.77776f && out[127] < 0.77779f &&
           out[255] > -1.00001f && out[255] < -0.99999f;
}
#endif
