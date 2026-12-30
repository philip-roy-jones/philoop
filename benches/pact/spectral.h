// Stereo short-time Fourier transform with sine windows and 50% overlap.
// Each channel holds an input window, one queued hop and an overlap tail.
namespace spectral {
constexpr unsigned N = 1024, hop = N / 2;
constexpr unsigned real = 4 * N, imag = 5 * N, window = 6 * N, gain = 7 * N;
constexpr unsigned cosine = 8 * N, sine = 9 * N, cursor = 10 * N;

template <class T>
static inline T load(const float *p) {
    T v;
    __builtin_memcpy(&v, p, sizeof(v));
    return v;
}

template <class T>
static inline void store(float *p, T v) {
    __builtin_memcpy(p, &v, sizeof(v));
}

// The forward transform decimates in frequency. Its bit-reversed bins feed
// the inverse transform directly, avoiding any permutation in the audio loop.
template <bool inverse, class T>
static void stage(float *s, unsigned half) {
    float *r = s + real, *i = s + imag;
    for (unsigned base = 0; base < N; base += 2 * half) {
#if UNROLL_DSP
#pragma clang loop unroll_count(4)
#endif
        for (unsigned j = 0; j < half; j += sizeof(T) / sizeof(float)) {
            const unsigned a = base + j, b = a + half;
            const T c = load<T>(s + cosine + half + j);
            const T q = load<T>(s + sine + half + j);
            const T ar = load<T>(r + a), ai = load<T>(i + a);
            const T br = load<T>(r + b), bi = load<T>(i + b);
            if constexpr (inverse) {
                const T tr = br * c - bi * q, ti = bi * c + br * q;
                store(r + a, ar + tr);
                store(i + a, ai + ti);
                store(r + b, ar - tr);
                store(i + b, ai - ti);
            } else {
                const T dr = ar - br, di = ai - bi;
                store(r + a, ar + br);
                store(i + a, ai + bi);
                store(r + b, dr * c + di * q);
                store(i + b, di * c - dr * q);
            }
        }
    }
}

template <bool inverse>
static void transform(float *s) {
    for (unsigned k = 1; k < N; k *= 2) {
        const unsigned half = inverse ? k : hop / k;
#if PACKED_DSP
        if (half >= 4) {
            stage<inverse, Pack>(s, half);
            continue;
        }
#endif
        stage<inverse, float>(s, half);
    }
}

static void render(float *s, float *history) {
    float *r = s + real, *i = s + imag;
    const float *w = s + window;
    for (unsigned j = 0; j < N; ++j) {
        r[j] = history[j] * w[j];
        i[j] = 0;
    }
    transform<false>(s);
    for (unsigned j = 0; j < N; ++j) {
        r[j] *= s[gain + j];
        i[j] *= s[gain + j];
    }
    transform<true>(s);
    float *queued = history + N, *tail = queued + hop;
    for (unsigned j = 0; j < hop; ++j) {
        queued[j] = tail[j] + r[j] * w[j] * (1.0f / N);
        tail[j] = r[j + hop] * w[j + hop] * (1.0f / N);
        history[j] = history[j + hop];
    }
}
} // namespace spectral

static constexpr unsigned STATE_FLOATS = spectral::cursor + 1;

static void init(float *s, double) {
    using namespace spectral;
    for (unsigned k = 0; k < STATE_FLOATS; ++k) s[k] = 0;
    // Rotate by pi/1024 in double precision, without platform math imports.
    constexpr double dc = 0.9999952938095762, dq = 0.0030679567629659763;
    double c = 1, q = 0;
    for (unsigned k = 0; k < N; ++k) {
        s[window + k] = float(q);
        const double x = c * c - q * q;
        if (k < hop) {
            s[cosine + hop + k] = float(x);
            s[sine + hop + k] = float(2 * c * q);
        }
        unsigned bin = 0;
        for (unsigned b = 1; b < N; b *= 2) bin = bin * 2 + ((k & b) != 0);
        // A smooth fixed EQ with gain 0.72 + 0.20 cos(w) + 0.08 cos(3w).
        s[gain + bin] = float(0.72 + 0.20 * x + 0.08 * x * (4 * x * x - 3));
        const double next = c * dc - q * dq;
        q = q * dc + c * dq;
        c = next;
    }
    for (unsigned half = 1; half < hop; half *= 2) {
        for (unsigned j = 0; j < half; ++j) {
            const unsigned src = hop + j * (hop / half);
            s[cosine + half + j] = s[cosine + src];
            s[sine + half + j] = s[sine + src];
        }
    }
}

static void process(float *s, const float *in, float *out, uint32_t n) {
    using namespace spectral;
    unsigned pos = unsigned(s[cursor]);
    for (unsigned offset = 0; offset < n;) {
        const unsigned len = n - offset < hop - pos ? n - offset : hop - pos;
        for (unsigned ch = 0; ch < 2; ++ch) {
            float *history = s + ch * 2 * N;
            const unsigned start = ch * n + offset;
            __builtin_memcpy(history + hop + pos, in + start, len * sizeof(float));
            __builtin_memcpy(out + start, history + N + pos, len * sizeof(float));
            if (pos + len == hop) render(s, history);
        }
        pos = (pos + len) % hop;
        offset += len;
    }
    s[cursor] = float(pos);
}

#ifndef __wasm__
static bool validate() {
    using namespace spectral;
    float state[STATE_FLOATS], in[256], out[256];
    init(state, 48000);
    // The EQ's inverse transform has five taps. Away from the window edges
    // overlap-add scales each side tap by cos(pi * distance / N).
    const unsigned impulse[] = {47, hop + 93};
    for (unsigned t = 0; t < 2 * N; t += 127) {
        for (unsigned ch = 0; ch < 2; ++ch)
            for (unsigned j = 0; j < 127; ++j)
                in[ch * 127 + j] = t + j == impulse[ch] ? 1.0f : 0.0f;
        process(state, in, out, 127);
        for (unsigned ch = 0; ch < 2; ++ch) {
            for (unsigned j = 0; j < 127; ++j) {
                const unsigned peak = N + impulse[ch], k = t + j;
                const unsigned d = k > peak ? k - peak : peak - k;
                const float expected = d == 0 ? 0.72f : d == 1 ? 0.09999953f :
                                       d == 3 ? 0.03999831f : 0.0f;
                if (!(__builtin_fabsf(out[ch * 127 + j] - expected) < 0.00001f)) return false;
            }
        }
    }
    return true;
}
#endif
