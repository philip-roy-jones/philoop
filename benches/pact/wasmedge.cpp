// WasmEdge 0.19 C API bridge for the locally compiled PACT fixtures only.
#include <wasmedge/wasmedge.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#define PUBLIC extern "C" __declspec(dllexport)
#else
#define PUBLIC extern "C" __attribute__((visibility("default")))
#endif

static bool check(WasmEdge_Result result) {
    if (WasmEdge_ResultOK(result)) return true;
    fprintf(stderr, "WasmEdge failed: %s\n", WasmEdge_ResultGetMessage(result));
    return false;
}

static WasmEdge_String name(const char *s) {
    return WasmEdge_StringWrap(s, uint32_t(strlen(s)));
}

struct Edge {
    WasmEdge_VMContext *vm;
    WasmEdge_ExecutorContext *executor;
    const WasmEdge_FunctionInstanceContext *process;
    WasmEdge_Value args[5];
    uint8_t *io;
    uint32_t input_bytes, output_bytes;

    // Keep the bridge independent of the compiler's C++ runtime DLL.
    static void *operator new(size_t n) noexcept { return malloc(n); }
    static void operator delete(void *ptr) noexcept { free(ptr); }

    ~Edge() {
        if (vm) WasmEdge_VMDelete(vm);
    }

    bool open(const char *path, uint32_t rate, uint32_t frames, uint32_t channels) {
        auto *config = WasmEdge_ConfigureCreate();
        if (!config) return false;
        WasmEdge_ConfigureSetRunMode(config, WasmEdge_RunMode_AOT);
        vm = WasmEdge_VMCreate(config, nullptr);
        WasmEdge_ConfigureDelete(config);
        if (!vm || !check(WasmEdge_VMLoadWasmFromFile(vm, path)) ||
            !check(WasmEdge_VMValidate(vm)) || !check(WasmEdge_VMInstantiate(vm))) return false;

        const auto *module = WasmEdge_VMGetActiveModule(vm);
        executor = WasmEdge_VMGetExecutorContext(vm);
        if (!module || !executor) return false;
        auto *memory = WasmEdge_ModuleInstanceFindMemory(module, name("memory"));
        auto *base_fn = WasmEdge_ModuleInstanceFindFunction(module, name("pact_io_base"));
        auto *init = WasmEdge_ModuleInstanceFindFunction(module, name("pact_init"));
        process = WasmEdge_ModuleInstanceFindFunction(module, name("pact_process"));
        if (!memory || !base_fn || !init || !process) return false;

        WasmEdge_Value result{};
        if (!check(WasmEdge_ExecutorInvoke(executor, base_fn, nullptr, 0, &result, 1))) return false;
        const uint32_t base = WasmEdge_ValueGetI32(result);
        if (!check(WasmEdge_MemoryInstanceGrowPage(memory, 1))) return false;
        const WasmEdge_Value params[] = {
            WasmEdge_ValueGenF64(rate), WasmEdge_ValueGenI32(frames),
            WasmEdge_ValueGenI32(channels), WasmEdge_ValueGenI32(2)
        };
        if (!check(WasmEdge_ExecutorInvoke(executor, init, params, 4, &result, 1)) ||
            WasmEdge_ValueGetI32(result) != 0) return false;

        // The embedded kernels never grow memory during processing.
        input_bytes = frames * channels * sizeof(float);
        output_bytes = frames * 2 * sizeof(float);
        io = WasmEdge_MemoryInstanceGetPointer(memory, base, input_bytes + output_bytes);
        if (!io) return false;
        args[0] = WasmEdge_ValueGenI32(base);
        args[1] = WasmEdge_ValueGenI32(base + input_bytes);
        args[2] = WasmEdge_ValueGenI32(frames);
        args[3] = args[4] = WasmEdge_ValueGenI32(0);
        return true;
    }
};

PUBLIC void *edge_open(const char *path, uint32_t rate, uint32_t frames, uint32_t channels) {
    if (!path || !rate || !frames || frames > 128 || (channels != 0 && channels != 2)) {
        fprintf(stderr, "Invalid WasmEdge fixture configuration\n");
        return nullptr;
    }
    auto *edge = new Edge{};
    if (edge && edge->open(path, rate, frames, channels)) return edge;
    fprintf(stderr, "Cannot initialize WasmEdge AOT fixture %s\n", path);
    delete edge;
    return nullptr;
}

PUBLIC int32_t edge_run(void *instance, const float *in, float *out) {
    auto *edge = static_cast<Edge *>(instance);
    if (!edge || !out || (edge->input_bytes && !in)) return -1;
    if (edge->input_bytes) memcpy(edge->io, in, edge->input_bytes);
    WasmEdge_Value result{};
    if (!check(WasmEdge_ExecutorInvoke(edge->executor, edge->process, edge->args, 5, &result, 1)))
        return -1;
    const int32_t status = WasmEdge_ValueGetI32(result);
    if (status == 0) memcpy(out, edge->io + edge->input_bytes, edge->output_bytes);
    return status;
}

PUBLIC void edge_close(void *instance) {
    delete static_cast<Edge *>(instance);
}
