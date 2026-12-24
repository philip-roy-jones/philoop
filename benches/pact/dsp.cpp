// One planar stereo kernel per library, built for the local CPU and wasm32.
#include <stdint.h>

#if KERNEL == 0
#define NAME "gain"
#elif KERNEL == 1
#define NAME "eq"
#elif KERNEL == 2
#define NAME "synth"
#elif KERNEL == 3
#define NAME "convolution"
#elif KERNEL == 4
#define NAME "spectral"
#elif KERNEL == 5
#define NAME "drive"
#else
#error Unknown kernel
#endif

#if PACKED_DSP && KERNEL != 0
using Pack = float __attribute__((ext_vector_type(4)));
#endif

#if KERNEL >= 3
#include "kernel.h"
#else
static constexpr unsigned STATE_FLOATS = 80;
static void init(float *s, double rate) {
    for (unsigned i = 0; i < STATE_FLOATS; ++i) s[i] = 0;
#if KERNEL == 2
    for (unsigned v = 0; v < 16; ++v) {
        s[v] = v * 0.0625f;
        s[16 + v] = 1.0f - s[v] - 0.03125f;
        s[32 + v] = float((110.0 + 15.625 * v) / rate);
    }
#endif
}

#if KERNEL == 2
// Saw oscillator with a two-sample polynomial correction at the wrap.
static inline float saw(float &phase, float step) {
    const float t = phase;
    phase += step;
    if (phase >= 1.0f) phase -= 1.0f;
    float y = 2.0f * t - 1.0f;
    if (t < step) {
        float u = t / step - 1.0f;
        y += u * u;
    } else if (t > 1.0f - step) {
        float u = (t - 1.0f) / step + 1.0f;
        y -= u * u;
    }
    return y;
}

#if PACKED_DSP
static inline Pack load4(const float *p) {
    Pack value;
    __builtin_memcpy(&value, p, sizeof(value));
    return value;
}

static inline void store4(float *p, Pack value) {
    __builtin_memcpy(p, &value, sizeof(value));
}

static inline Pack saw(Pack &phase, Pack step) {
    const Pack t = phase;
    phase += step;
    phase = phase >= 1.0f ? phase - 1.0f : phase;
    Pack y = 2.0f * t - 1.0f;
    const auto start = t < step;
    const auto end = t > 1.0f - step;
    if (__builtin_reduce_or(start | end)) {
        const Pack ratio = (start ? t : t - 1.0f) / step;
        const Pack u = start ? ratio - 1.0f : ratio + 1.0f;
        y = start ? y + u * u : (end ? y - u * u : y);
    }
    return y;
}

static void synth4(float *s, float *out, uint32_t n) {
    for (unsigned v = 0; v < 16; v += 4) {
        Pack a = load4(s + v), b = load4(s + 16 + v);
        const Pack step = load4(s + 32 + v);
        Pack low = load4(s + 48 + v), band = load4(s + 64 + v);
        auto frame = [&]() {
            const Pack x = saw(a, step) + saw(b, step * 1.004f);
            low += 0.19f * band;
            band += 0.19f * (x - low - 0.65f * band);
            return low;
        };
        for (uint32_t i = 0; i + 3 < n; i += 4) {
            // Filter four voices in parallel, then transpose to four frames
            // per voice, preserving the original order of the sixteen adds.
            const Pack f0 = frame(), f1 = frame(), f2 = frame(), f3 = frame();
            const Pack ab0 = __builtin_shufflevector(f0, f1, 0, 4, 1, 5);
            const Pack ab1 = __builtin_shufflevector(f2, f3, 0, 4, 1, 5);
            const Pack cd0 = __builtin_shufflevector(f0, f1, 2, 6, 3, 7);
            const Pack cd1 = __builtin_shufflevector(f2, f3, 2, 6, 3, 7);
            Pack left = v == 0 ? Pack{} : load4(out + i);
            Pack right = v == 0 ? Pack{} : load4(out + n + i);
            auto mix = [&](unsigned lane, Pack samples) {
                const float pan = (v + lane + 0.5f) / 16.0f;
                left += (1.0f - pan) * samples;
                right += pan * samples;
            };
            mix(0, __builtin_shufflevector(ab0, ab1, 0, 1, 4, 5));
            mix(1, __builtin_shufflevector(ab0, ab1, 2, 3, 6, 7));
            mix(2, __builtin_shufflevector(cd0, cd1, 0, 1, 4, 5));
            mix(3, __builtin_shufflevector(cd0, cd1, 2, 3, 6, 7));
            store4(out + i, v == 12 ? left * 0.03125f : left);
            store4(out + n + i, v == 12 ? right * 0.03125f : right);
        }
        store4(s + v, a);
        store4(s + 16 + v, b);
        store4(s + 48 + v, low);
        store4(s + 64 + v, band);
    }
}
#endif
#endif

static void process(float *s, const float *in, float *out, uint32_t n) {
#if KERNEL == 0
#if PACKED_DSP
#pragma clang loop vectorize(enable) interleave_count(8)
#endif
    for (uint32_t i = 0; i < 2 * n; ++i) out[i] = in[i] * 0.6875f;
#elif KERNEL == 1
    // Four peaking biquads, fixed normalized frequencies. Coefficients
    // correspond to 130, 500, 2500 and 9000 Hz at 48 kHz.
    static constexpr float bands[4][5] = {
        {1.0036587742f, -1.9819751017f, 0.97860332927f, -1.9819751017f, 0.98226210342f},
        {0.98588670948f, -1.9107920837f, 0.92900530506f, -1.9107920837f, 0.91489201454f},
        {1.0322536279f, -1.7107120167f, 0.77433374682f, -1.7107120167f, 0.80658737472f},
        {0.95019121986f, -0.52500859140f, 0.42172234368f, -0.52500859140f, 0.37191356354f},
    };
#if PACKED_DSP
    // Each band packs [z0 left, z0 right, z1 left, z1 right].
    Pack z[4];
    for (unsigned b = 0; b < 4; ++b) {
        const float *d = s + 2 * b;
        z[b] = Pack{d[0], d[8], d[1], d[9]};
    }
#pragma clang loop unroll_count(2)
    for (uint32_t i = 0; i < n; ++i) {
        Pack x = {in[i], in[n + i], in[i], in[n + i]};
        for (unsigned b = 0; b < 4; ++b) {
            const float *c = bands[b];
            const Pack y = x * c[0] + z[b].xyxy;
            const Pack next = x * Pack{c[1], c[1], c[2], c[2]}
                            - y * Pack{c[3], c[3], c[4], c[4]};
            z[b] = __builtin_shufflevector(next + z[b].zwzw, next, 0, 1, 6, 7);
            x = y;
        }
        out[i] = x[0];
        out[n + i] = x[1];
    }
    for (unsigned b = 0; b < 4; ++b) {
        float *d = s + 2 * b;
        d[0] = z[b][0];
        d[8] = z[b][1];
        d[1] = z[b][2];
        d[9] = z[b][3];
    }
#else
    for (unsigned channel = 0; channel < 2; ++channel) {
        for (uint32_t i = channel * n; i < (channel + 1) * n; ++i) {
            float x = in[i];
            for (unsigned b = 0; b < 4; ++b) {
                const float *c = bands[b];
                float *z = s + channel * 8 + b * 2;
                const float y = x * c[0] + z[0];
                z[0] = x * c[1] - y * c[3] + z[1];
                z[1] = x * c[2] - y * c[4];
                x = y;
            }
            out[i] = x;
        }
    }
#endif
#else
    // Sixteen sustained voices, each with two detuned saws, a resonant
    // state-variable filter and fixed panning. No note scheduling.
#if PACKED_DSP
    synth4(s, out, n);
    for (uint32_t i = n - n % 4; i < n; ++i) {
#else
    for (uint32_t i = 0; i < n; ++i) {
#endif
        float left = 0, right = 0;
        for (unsigned v = 0; v < 16; ++v) {
            const float step = s[32 + v];
            const float x = saw(s[v], step) + saw(s[16 + v], step * 1.004f);
            float &low = s[48 + v], &band = s[64 + v];
            low += 0.19f * band;
            band += 0.19f * (x - low - 0.65f * band);
            const float pan = (v + 0.5f) / 16.0f;
            left += (1.0f - pan) * low;
            right += pan * low;
        }
        out[i] = left * 0.03125f;
        out[n + i] = right * 0.03125f;
    }
#endif
}

#endif

#ifdef __wasm__
#define EXPORT(name) extern "C" __attribute__((export_name(#name)))
static float state[STATE_FLOATS];
static double sample_rate;
extern "C" unsigned char __heap_base;
static const char manifest[] =
    R"({"id":"org.philoop.bench.)" NAME R"(","name":")" NAME R"(","version":"1.0.0",)"
#if KERNEL == 2
    R"("category":"instrument",)"
#else
    R"("category":"effect","audio_inputs":[{"name":"In","channels":2,"main":true}],)"
#if KERNEL == 4
    R"("latency_samples":1024,)"
#elif KERNEL == 5
    R"("latency_samples":31,)"
#endif
#endif
    R"("audio_outputs":[{"name":"Out","channels":2,"main":true}]})";

EXPORT(pact_abi_version) uint32_t pact_abi_version() { return 1; }
EXPORT(pact_io_base) uint32_t pact_io_base() { return uintptr_t(&__heap_base); }
EXPORT(pact_describe) uint32_t pact_describe(char *dst, uint32_t cap) {
    constexpr uint32_t len = sizeof(manifest) - 1;
    if (cap >= len) __builtin_memcpy(dst, manifest, len);
    return len;
}
EXPORT(pact_init) int pact_init(double rate, uint32_t, uint32_t, uint32_t) {
    sample_rate = rate;
    init(state, rate);
    return 0;
}
EXPORT(pact_reset) void pact_reset() { init(state, sample_rate); }
EXPORT(pact_get_param) double pact_get_param(uint32_t) { return 0; }
EXPORT(pact_set_param) void pact_set_param(uint32_t, double) {}
EXPORT(pact_process) int pact_process(const float *in, float *out, uint32_t n,
                                     const void *, uint32_t) {
    process(state, in, out, n);
    return 0;
}
#else
#ifdef _WIN32
#define PUBLIC extern "C" __declspec(dllexport)
#else
#define PUBLIC extern "C" __attribute__((visibility("default")))
#endif
PUBLIC uint32_t native_state_floats() { return STATE_FLOATS; }
#if KERNEL >= 3
PUBLIC int native_validate() { return validate() ? 1 : 0; }
#endif
PUBLIC void native_init(float *state, double rate) { init(state, rate); }
PUBLIC void native_process(float *state, const float *in, float *out, uint32_t n) {
    process(state, in, out, n);
}
#endif
