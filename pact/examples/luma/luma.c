#include <stdint.h>

#define EXPORT(name) __attribute__((export_name(#name)))
#define MATH(name) __attribute__((import_module("pact_math"), import_name(#name)))
extern float MATH(sin_f32) sin_f32(float);
extern float MATH(exp2_f32) exp2_f32(float);
extern unsigned char __heap_base;

#define JSON(...) #__VA_ARGS__
static const char manifest[] = JSON({
  "id": "org.philoop.luma", "category": "instrument",
  "name": "Luma", "vendor": "Philoop", "version": "1.0.0",
  "description": "Velocity-sensitive electric keys with a bright struck tine and a pair of gently detuned resonators.",
  "audio_outputs": [{"name":"Main","channels":2,"main":true}],
  "voices": 12, "tail_samples": 57600, "capabilities": {"note_input": true},
  "params": [
    {"id":0,"key":"tone","name":"Tone","group":"Timbre","unit":"%","min":0,"max":100,"default":58},
    {"id":1,"key":"strike","name":"Strike","group":"Timbre","unit":"%","min":0,"max":100,"default":44},
    {"id":2,"key":"decay","name":"Decay","group":"Envelope","unit":"ms","min":100,"max":4000,"default":1250,"curve":"log"},
    {"id":3,"key":"release","name":"Release","group":"Envelope","unit":"ms","min":20,"max":1200,"default":260,"curve":"log"},
    {"id":4,"key":"width","name":"Width","group":"Output","unit":"%","min":0,"max":100,"default":48},
    {"id":5,"key":"level","name":"Level","group":"Output","unit":"%","min":0,"max":100,"default":70}
  ]
});

enum { TONE, STRIKE, DECAY, RELEASE, WIDTH, LEVEL, PARAMS };
enum { VOICES = 12, TABLE = 2048 };
enum { NOTE_ON = 1, NOTE_OFF, CHOKE, PARAM_CHANGE, MIDI_CC, PITCH_BEND };
typedef struct {
    uint32_t frame, kind, key;
    int32_t id;
    double value;
} Event;
_Static_assert(sizeof(Event) == 24, "PACT event size");

typedef struct {
    uint32_t key;
    int32_t id;
    float step, velocity, amplitude, attack, transient;
    float left, right, tine, last_l, last_r;
    int released;
} Voice;

static Voice voices[VOICES];
static const double defaults[PARAMS] = {58, 44, 1250, 260, 48, 70};
static double params[PARAMS];
static float wave[TABLE + 1], bend[16], rate, rise, fall, damping, hit;
static float tone, strike, width, level, smooth, residual_l, residual_r;

EXPORT(pact_abi_version) uint32_t version(void) { return 1; }
EXPORT(pact_io_base) uint32_t base(void) { return ((uintptr_t)&__heap_base + 7u) & ~7u; }
EXPORT(pact_describe) int describe(char *out, uint32_t capacity) {
    uint32_t len = sizeof(manifest) - 1;
    if (len <= capacity) __builtin_memcpy(out, manifest, len);
    return len;
}

EXPORT(pact_get_param) double get_param(uint32_t id) { return id < PARAMS ? params[id] : 0; }
EXPORT(pact_set_param) void set_param(uint32_t id, double value) {
    if (id >= PARAMS || !__builtin_isfinite(value)) return;
    double min = id == DECAY ? 100 : id == RELEASE ? 20 : 0;
    double max = id == DECAY ? 4000 : id == RELEASE ? 1200 : 100;
    params[id] = value < min ? min : value > max ? max : value;
    if (id == DECAY) fall = exp2_f32(-5000.f / (rate * params[id]));
    if (id == RELEASE) damping = exp2_f32(-15000.f / (rate * params[id]));
}

EXPORT(pact_reset) void reset(void) {
    __builtin_memset(voices, 0, sizeof voices);
    for (int i = 0; i < 16; i++) bend[i] = 1;
    residual_l = residual_r = 0;
    tone = params[TONE] * .01;
    strike = params[STRIKE] * .01;
    width = params[WIDTH] * .01;
    level = params[LEVEL] * .01;
}

EXPORT(pact_init) int init(double sr, uint32_t block, uint32_t inputs, uint32_t outputs) {
    if (!(sr > 0) || !block || inputs || outputs != 2) return -1;
    rate = sr;
    for (int i = 0; i < TABLE; i++) wave[i] = sin_f32(6.28318530718f * i / TABLE);
    wave[TABLE] = wave[0];
    rise = 1 - exp2_f32(-980.f / rate);
    hit = exp2_f32(-18.f / rate);
    smooth = 1 - exp2_f32(-300.f / rate);
    for (int i = 0; i < PARAMS; i++) set_param(i, defaults[i]);
    reset();
    return 0;
}

static float cycle(float phase) { return phase - __builtin_floorf(phase); }
static float sine(float phase) {
    float x = phase * TABLE;
    unsigned i = (unsigned)x;
    return wave[i] + (wave[i + 1] - wave[i]) * (x - i);
}

static void silence(Voice *v) {
    residual_l += v->last_l;
    residual_r += v->last_r;
    *v = (Voice){0};
}

static void event(const Event *e) {
    if (e->kind == PARAM_CHANGE) {
        set_param(e->key, e->value);
    } else if (e->kind == PITCH_BEND) {
        bend[e->key & 15] = exp2_f32(e->value / 6.);
    } else if (e->kind == NOTE_ON && e->value > 0) {
        Voice *v = voices;
        for (int i = 1; i < VOICES; i++)
            if (voices[i].amplitude < v->amplitude) v = voices + i;
        silence(v);
        v->id = e->id;
        v->key = e->key;
        v->step = (440.f / rate) * exp2_f32(((int)(v->key & 127) - 69) / 12.f);
        v->velocity = e->value;
        v->amplitude = v->velocity * (.58f + .42f * v->velocity);
        v->transient = 1;
    } else if (e->kind == NOTE_OFF || e->kind == CHOKE || e->kind == NOTE_ON) {
        for (int i = 0; i < VOICES; i++) {
            Voice *v = voices + i;
            if (e->id >= 0 ? v->id != e->id : v->key != e->key) continue;
            if (e->kind == CHOKE) silence(v);
            else v->released = 1;
        }
    }
}

static float band(float step) {
    return step < .35f ? 1 : step > .48f ? 0 : (.48f - step) / .13f;
}

EXPORT(pact_process) int process(const float *input, float *out, uint32_t frames,
                                 const Event *events, uint32_t count) {
    (void)input;
    uint32_t next = 0;
    for (uint32_t n = 0; n < frames; n++) {
        while (next < count && events[next].frame <= n) event(events + next++);
        tone += smooth * (params[TONE] * .01f - tone);
        strike += smooth * (params[STRIKE] * .01f - strike);
        width += smooth * (params[WIDTH] * .01f - width);
        level += smooth * (params[LEVEL] * .01f - level);
        float l = residual_l, r = residual_r;
        residual_l = __builtin_fabsf(l) > 1e-8f ? l * (1 - rise) : 0;
        residual_r = __builtin_fabsf(r) > 1e-8f ? r * (1 - rise) : 0;
        for (int i = 0; i < VOICES; i++) {
            Voice *v = voices + i;
            if (!v->amplitude) continue;
            float step = v->step * bend[(v->key >> 16) & 15];
            v->attack += rise * (1 - v->attack);
            float gain = v->amplitude * v->attack * band(step);
            float a = sine(v->left), b = sine(v->right);
            float brightness = tone * v->amplitude;
            float body = .5f * (a + b);
            float spread = .5f * width * (a - b);
            float overtones = .56f * band(2 * step) * sine(cycle(2 * v->left))
                            + .27f * band(3 * step) * sine(cycle(3 * v->right));
            float hammer = strike * v->velocity * v->transient;
            float mid = body + brightness * overtones
                      + hammer * band(5.41f * step) * sine(v->tine);
            v->last_l = gain * (mid + spread);
            v->last_r = gain * (mid - spread);
            l += v->last_l;
            r += v->last_r;
            v->left = cycle(v->left + step * .9989f);
            v->right = cycle(v->right + step * 1.0011f);
            v->tine = cycle(v->tine + step * 5.41f);
            v->transient = v->transient > 1e-8f ? v->transient * hit : 0;
            v->amplitude *= v->released ? damping : fall;
            if (v->amplitude < .00003f) silence(v);
        }
        out[n] = l * level * .31f;
        out[n + frames] = r * level * .31f;
    }
    return 0;
}
