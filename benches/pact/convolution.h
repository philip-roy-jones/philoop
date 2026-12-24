// Direct stereo convolution with an independent delay line per channel.
// Store taps in reverse order so the dot product reads a contiguous window.
static constexpr unsigned TAPS = 1024;
static constexpr unsigned LINE = TAPS - 1 + 128;
static constexpr unsigned STATE_FLOATS = TAPS + 2 * LINE;

static void init(float *s, double) {
    uint32_t noise = 42;
    float decay = 0.045f;
    s[TAPS - 1] = 0.5f;
    for (unsigned i = 1; i < TAPS; ++i) {
        noise = noise * 1664525u + 1013904223u;
        s[TAPS - 1 - i] = decay * (float(noise >> 8) / 8388608.f - 1.f);
        decay *= 0.996f;
    }
    for (unsigned i = TAPS; i < STATE_FLOATS; ++i) s[i] = 0;
}

static void process(float *s, const float *in, float *out, uint32_t n) {
    for (unsigned ch = 0; ch < 2; ++ch) {
        float *line = s + TAPS + ch * LINE;
        __builtin_memcpy(line + TAPS - 1, in + ch * n, n * sizeof(float));
        unsigned i = 0;
#if PACKED_DSP
        // Four independent vectors hide multiply-add latency while preserving
        // the scalar accumulation order for every output frame.
        for (; i + 16 <= n; i += 16) {
            Pack sums[4] = {};
#if UNROLL_DSP
#pragma clang loop unroll_count(8)
#endif
            for (unsigned k = 0; k < TAPS; ++k) {
                for (unsigned j = 0; j < 4; ++j) {
                    Pack x;
                    __builtin_memcpy(&x, line + i + k + 4 * j, sizeof(x));
                    sums[j] += x * s[k];
                }
            }
            __builtin_memcpy(out + ch * n + i, sums, sizeof(sums));
        }
#endif
        for (; i < n; ++i) {
            float sum = 0;
            for (unsigned k = 0; k < TAPS; ++k) sum += line[i + k] * s[k];
            out[ch * n + i] = sum;
        }
        __builtin_memmove(line, line + n, (TAPS - 1) * sizeof(float));
    }
}

#ifndef __wasm__
static bool validate() {
    float state[STATE_FLOATS], in[256] = {}, out[256];
    init(state, 48000);
    in[0] = 1;
    for (unsigned t = 0; t <= TAPS; t += 128) {
        process(state, in, out, 128);
        in[0] = 0;
        for (unsigned j = 0; j < 128; ++j) {
            const float expected = t + j < TAPS ? state[TAPS - 1 - t - j] : 0;
            if (out[j] != expected || out[j + 128] != 0) return false;
        }
    }
    return true;
}
#endif
