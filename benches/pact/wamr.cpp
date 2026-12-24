// WAMR 2.4.6 AOT bridge for the profiler's own fixed-size, single-threaded fixtures.
#include <wasm_export.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#define PUBLIC extern "C" __declspec(dllexport)
#else
#define PUBLIC extern "C" __attribute__((visibility("default")))
#endif

static unsigned live;

struct Wamr {
    uint8_t *binary, *io;
    wasm_module_t module;
    wasm_module_inst_t instance;
    wasm_exec_env_t env;
    wasm_function_inst_t process;
    uint32_t base, frames, input_bytes, output_bytes;

    static void *operator new(size_t n) noexcept { return malloc(n); }
    static void operator delete(void *ptr) noexcept { free(ptr); }

    ~Wamr() {
        if (instance) wasm_runtime_deinstantiate(instance);
        if (module) wasm_runtime_unload(module);
        free(binary);
        if (--live == 0) wasm_runtime_destroy();
    }

    bool call(wasm_function_inst_t fn, uint32_t count, uint32_t *args) {
        if (wasm_runtime_call_wasm(env, fn, count, args)) return true;
        const char *error = wasm_runtime_get_exception(instance);
        fprintf(stderr, "WAMR call failed: %s\n", error ? error : "unknown error");
        return false;
    }

    bool open(const char *path, uint32_t rate, uint32_t n, uint32_t channels) {
        // WAMR can modify the buffer and retain references until module unload.
        FILE *file = fopen(path, "rb");
        if (!file) return false;
        const long size = fseek(file, 0, SEEK_END) == 0 ? ftell(file) : -1;
        if (size > 0 && uint64_t(size) <= UINT32_MAX)
            binary = static_cast<uint8_t *>(malloc(size));
        const bool read = binary && fseek(file, 0, SEEK_SET) == 0 &&
                          fread(binary, 1, size, file) == size_t(size);
        fclose(file);
        if (!read || wasm_runtime_get_file_package_type(binary, uint32_t(size)) != Wasm_Module_AoT)
            return false;

        char error[256] = {};
        module = wasm_runtime_load(binary, uint32_t(size), error, sizeof(error));
        if (module) instance = wasm_runtime_instantiate(module, 64 * 1024, 0, error, sizeof(error));
        if (!instance) {
            fprintf(stderr, "WAMR load failed: %s\n", error);
            return false;
        }
        env = wasm_runtime_get_exec_env_singleton(instance);
        auto base_fn = wasm_runtime_lookup_function(instance, "pact_io_base");
        auto init = wasm_runtime_lookup_function(instance, "pact_init");
        process = wasm_runtime_lookup_function(instance, "pact_process");
        if (!env || !base_fn || !init || !process || !call(base_fn, 0, &base)) return false;

        const double sample_rate = rate;
        alignas(double) uint32_t args[] = {0, 0, n, channels, 2};
        memcpy(args, &sample_rate, sizeof(sample_rate));
        if (!call(init, 5, args) || args[0] != 0) return false;

        // The fixtures already have sufficient linear memory and never grow it.
        frames = n;
        input_bytes = n * channels * sizeof(float);
        output_bytes = n * 2 * sizeof(float);
        if (!wasm_runtime_validate_app_addr(instance, base, input_bytes + output_bytes))
            return false;
        io = static_cast<uint8_t *>(wasm_runtime_addr_app_to_native(instance, base));
        return io != nullptr;
    }
};

PUBLIC void *wamr_open(const char *path, uint32_t rate, uint32_t frames, uint32_t channels) {
    if (!path || !rate || !frames || frames > 128 || (channels != 0 && channels != 2))
        return nullptr;
    if (!live) {
        if (!wasm_runtime_init()) {
            fprintf(stderr, "WAMR initialization failed\n");
            return nullptr;
        }
        // Keep loader warnings off the profiler's JSON stream.
        wasm_runtime_set_log_level(WASM_LOG_LEVEL_ERROR);
    }
    auto *w = new Wamr{};
    if (!w) {
        if (!live) wasm_runtime_destroy();
        return nullptr;
    }
    ++live;
    if (w->open(path, rate, frames, channels)) return w;
    fprintf(stderr, "Cannot initialize WAMR AOT fixture %s\n", path);
    delete w;
    return nullptr;
}

PUBLIC int32_t wamr_run(void *instance, const float *input, float *output) {
    auto *w = static_cast<Wamr *>(instance);
    if (!w || !output || (w->input_bytes && !input)) return -1;
    if (w->input_bytes) memcpy(w->io, input, w->input_bytes);
    uint32_t args[] = {w->base, w->base + w->input_bytes, w->frames, 0, 0};
    if (!w->call(w->process, 5, args)) return -1;
    if (args[0] == 0) memcpy(output, w->io + w->input_bytes, w->output_bytes);
    return int32_t(args[0]);
}

PUBLIC void wamr_close(void *instance) {
    delete static_cast<Wamr *>(instance);
}
