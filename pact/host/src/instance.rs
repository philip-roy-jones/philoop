use crate::{engine::CompiledCore, math, wt};
use anyhow::{bail, ensure, Context, Result};
use pact_spec::{
    abi::{
        exports, ERR_BUFFER_TOO_SMALL, ERR_INTERNAL, ERR_INVALID_ARG, ERR_NOT_FOUND,
        ERR_UNSUPPORTED, MAX_BLOCK_FRAMES, MAX_CHANNELS, MAX_EVENTS_PER_BLOCK, MAX_FORMAT_BYTES,
        MAX_MANIFEST_BYTES, MAX_STATE_BYTES, MAX_TELEMETRY_FLOATS, MAX_TOOL_BYTES, RENDER_OFFLINE,
        TRACK_INFO_SIZE, TRANSPORT_SIZE,
    },
    Event, Manifest, TrackInfo, Transport, ABI_VERSION, EVENT_SIZE,
};
use serde_json::{json, Map, Value};
use wasmtime::{
    Instance, Linker, Memory, ResourceLimiter, Store, TypedFunc, WasmParams, WasmResults,
};

const WASM_PAGE: usize = 65_536;

struct SandboxState {
    max_memory: usize,
    max_tables: usize,
}

impl ResourceLimiter for SandboxState {
    fn memory_growing(
        &mut self,
        _current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> std::result::Result<bool, wasmtime::Error> {
        let limit = maximum.map_or(self.max_memory, |m| m.min(self.max_memory));
        Ok(desired <= limit)
    }

    fn table_growing(
        &mut self,
        _current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> std::result::Result<bool, wasmtime::Error> {
        let limit = maximum.map_or(self.max_tables, |m| m.min(self.max_tables));
        Ok(desired <= limit)
    }
}

enum Allocator {
    /// Host owns all linear memory starting at `io_base`.
    HostArena { base: u32 },
    /// Module manages its own heap and exports `op_alloc(size) -> ptr`.
    GuestAlloc(TypedFunc<u32, u32>),
}

/// Pre-allocated linear-memory layout for zero-allocation `process()`.
struct AudioArena {
    in_ptr: u32,
    out_ptr: u32,
    events_ptr: u32,
    ctrl_ptr: u32,
    ctrl_cap: u32,
    /// The transport record for the next block.
    transport_ptr: u32,
    /// The track record during `pact_set_track_info`.
    track_ptr: u32,
}

fn align_up(offset: u32, align: u32) -> Result<u32> {
    let mask = align - 1;
    offset
        .checked_add(mask)
        .map(|v| v & !mask)
        .context("linear memory arena overflow")
}

type InvokeToolFn = TypedFunc<(u32, u32, u32, u32, u32, u32), i32>;
/// `pact_set_transport(info_ptr, info_len)` and `pact_set_track_info(info_ptr, info_len)`.
type RecordFn = TypedFunc<(u32, u32), ()>;

/// An optional export: absent, or present with exactly this signature. A
/// core whose optional export has another signature is refused.
fn optional<P: WasmParams, R: WasmResults>(
    inst: &Instance,
    store: &mut Store<SandboxState>,
    name: &str,
) -> Result<Option<TypedFunc<P, R>>> {
    if inst.get_export(&mut *store, name).is_none() {
        return Ok(None);
    }
    wt(
        inst.get_typed_func::<P, R>(&mut *store, name),
        &format!("PACT export `{name}` has the wrong signature"),
    )
    .map(Some)
}

struct Described {
    store: Store<SandboxState>,
    inst: Instance,
    memory: Memory,
    allocator: Allocator,
    manifest: Manifest,
    desc_cap: u32,
}

pub(crate) fn descriptor(core: &CompiledCore) -> Result<&Manifest> {
    if core.descriptor.get().is_none() {
        describe(core)?;
    }
    Ok(core.descriptor.get().expect("successful describe"))
}

fn describe(compiled: &CompiledCore) -> Result<Described> {
    let mut linker = Linker::new(&compiled.engine);
    math::register(&mut linker)?;

    let mut store = Store::new(
        &compiled.engine,
        SandboxState {
            max_memory: compiled.config.max_memory_bytes,
            max_tables: compiled.config.max_table_elements,
        },
    );
    store.limiter(|s| s);
    let control_ticks = compiled.config.control_ticks();
    store.set_epoch_deadline(control_ticks);

    let inst = wt(
        linker.instantiate(&mut store, &compiled.module),
        "failed to instantiate PACT module",
    )?;

    let memory = inst
        .get_memory(&mut store, exports::MEMORY)
        .context("PACT module missing linear memory export `memory`")?;

    let fn_abi = wt(
        inst.get_typed_func::<(), u32>(&mut store, exports::ABI_VERSION),
        "PACT module missing `pact_abi_version`",
    )?;
    let version = wt(
        fn_abi.call(&mut store, ()),
        "trap inside `pact_abi_version`",
    )?;
    ensure!(
        version == ABI_VERSION,
        "unsupported PACT ABI version {version} (host expects {ABI_VERSION})"
    );

    let allocator = if let Some(alloc) = optional::<u32, u32>(&inst, &mut store, exports::ALLOC)? {
        Allocator::GuestAlloc(alloc)
    } else {
        let io_base = wt(
            inst.get_typed_func::<(), u32>(&mut store, exports::IO_BASE),
            "PACT module must export either `pact_io_base` or `pact_alloc`",
        )?;
        let base = wt(io_base.call(&mut store, ()), "trap inside `pact_io_base`")?;
        Allocator::HostArena { base }
    };

    let fn_describe = wt(
        inst.get_typed_func::<(u32, u32), i32>(&mut store, exports::DESCRIBE),
        "PACT module missing `pact_describe`",
    )?;
    store.set_epoch_deadline(control_ticks);
    let needed = wt(
        fn_describe.call(&mut store, (0, 0)),
        "trap inside `pact_describe`",
    )?;
    ensure!(
        needed > 0 && (needed as usize) <= MAX_MANIFEST_BYTES,
        "invalid PACT manifest size {needed}"
    );
    let desc_cap = needed as u32;
    let desc_ptr = reserve_temp(&mut store, &memory, &allocator, desc_cap)?;
    store.set_epoch_deadline(control_ticks);
    let written = wt(
        fn_describe.call(&mut store, (desc_ptr, desc_cap)),
        "trap inside `pact_describe`",
    )?;
    ensure!(
        written == needed,
        "PACT `pact_describe` returned inconsistent size {written} (expected {needed})"
    );
    let manifest_bytes = read_guest(&store, &memory, desc_ptr, written as usize)?;
    let manifest: Manifest =
        serde_json::from_slice(&manifest_bytes).context("invalid PACT manifest JSON")?;
    manifest
        .validate()
        .map_err(|e| anyhow::anyhow!("invalid PACT manifest: {e}"))?;

    let first = compiled.descriptor.get_or_init(|| manifest.clone());
    ensure!(
        first == &manifest,
        "PACT guest manifest changed between instances"
    );
    Ok(Described {
        store,
        inst,
        memory,
        allocator,
        manifest,
        desc_cap,
    })
}

/// An isolated, live PACT v1 audio core instance backed by Cranelift JIT code.
pub struct PactInstance {
    pub(crate) preset_selection: Option<crate::presets::PresetSelection>,
    writable_ids: Vec<u32>,
    store: Store<SandboxState>,
    memory: Memory,
    allocator: Allocator,
    arena: AudioArena,
    manifest: Manifest,
    sha256: String,
    sample_rate: f64,
    max_block: u32,
    in_channels: u32,
    out_channels: u32,
    process_ticks: u64,
    control_ticks: u64,
    fault: Option<String>,

    fn_reset: TypedFunc<(), ()>,
    fn_process: TypedFunc<(u32, u32, u32, u32, u32), i32>,
    fn_set_param: TypedFunc<(u32, f64), ()>,
    fn_get_param: TypedFunc<u32, f64>,

    fn_format_param: Option<TypedFunc<(u32, f64, u32, u32), i32>>,
    fn_parse_param: Option<TypedFunc<(u32, u32, u32, u32), i32>>,
    fn_get_state: Option<TypedFunc<(u32, u32), i32>>,
    fn_set_state: Option<TypedFunc<(u32, u32), i32>>,
    setter_only_state: Option<Vec<u8>>,
    fn_read_telemetry: Option<TypedFunc<(u32, u32, u32), i32>>,
    fn_invoke_tool: Option<InvokeToolFn>,
    fn_set_transport: Option<RecordFn>,
    fn_set_render_mode: Option<TypedFunc<u32, i32>>,
    fn_set_track_info: Option<RecordFn>,
    render_mode: u32,
}

impl PactInstance {
    pub(crate) fn new(
        compiled: &CompiledCore,
        sample_rate: f64,
        max_block: u32,
        in_channels: Option<u32>,
        out_channels: Option<u32>,
    ) -> Result<Self> {
        ensure!(
            sample_rate.is_finite() && (1.0..=384_000.0).contains(&sample_rate),
            "invalid PACT sample rate {sample_rate}"
        );
        ensure!(
            (1..=MAX_BLOCK_FRAMES).contains(&max_block),
            "invalid PACT max_block {max_block} (must be 1..={MAX_BLOCK_FRAMES})"
        );

        let Described {
            mut store,
            inst,
            memory,
            allocator,
            manifest,
            desc_cap,
        } = describe(compiled)?;
        let control_ticks = compiled.config.control_ticks();
        let process_ticks = compiled.config.process_ticks();
        let fn_init = wt(
            inst.get_typed_func::<(f64, u32, u32, u32), i32>(&mut store, exports::INIT),
            "PACT module missing `pact_init`",
        )?;
        let fn_reset = wt(
            inst.get_typed_func::<(), ()>(&mut store, exports::RESET),
            "PACT module missing `pact_reset`",
        )?;
        let fn_process = wt(
            inst.get_typed_func::<(u32, u32, u32, u32, u32), i32>(&mut store, exports::PROCESS),
            "PACT module missing `pact_process`",
        )?;
        let fn_set_param = wt(
            inst.get_typed_func::<(u32, f64), ()>(&mut store, exports::SET_PARAM),
            "PACT module missing `pact_set_param`",
        )?;
        let fn_get_param = wt(
            inst.get_typed_func::<u32, f64>(&mut store, exports::GET_PARAM),
            "PACT module missing `pact_get_param`",
        )?;

        let fn_format_param =
            optional::<(u32, f64, u32, u32), i32>(&inst, &mut store, exports::FORMAT_PARAM)?;
        let fn_parse_param =
            optional::<(u32, u32, u32, u32), i32>(&inst, &mut store, exports::PARSE_PARAM)?;
        let fn_get_state = optional::<(u32, u32), i32>(&inst, &mut store, exports::GET_STATE)?;
        let fn_set_state = optional::<(u32, u32), i32>(&inst, &mut store, exports::SET_STATE)?;
        let fn_read_telemetry =
            optional::<(u32, u32, u32), i32>(&inst, &mut store, exports::READ_TELEMETRY)?;
        let fn_invoke_tool = optional::<(u32, u32, u32, u32, u32, u32), i32>(
            &inst,
            &mut store,
            exports::INVOKE_TOOL,
        )?;
        let fn_set_transport =
            optional::<(u32, u32), ()>(&inst, &mut store, exports::SET_TRANSPORT)?;
        let fn_set_render_mode = optional::<u32, i32>(&inst, &mut store, exports::SET_RENDER_MODE)?;
        let fn_set_track_info =
            optional::<(u32, u32), ()>(&inst, &mut store, exports::SET_TRACK_INFO)?;

        let in_ch = in_channels.unwrap_or_else(|| manifest.total_input_channels());
        let out_ch = out_channels.unwrap_or_else(|| manifest.total_output_channels());
        ensure!(
            in_ch <= MAX_CHANNELS && (1..=MAX_CHANNELS).contains(&out_ch),
            "invalid channel configuration {in_ch} in / {out_ch} out"
        );

        store.set_epoch_deadline(control_ticks);
        let status = wt(
            fn_init.call(&mut store, (sample_rate, max_block, in_ch, out_ch)),
            "trap inside `pact_init`",
        )?;
        check_status("pact_init", status)?;

        let arena = allocate_arena(
            &mut store,
            &memory,
            &allocator,
            in_ch,
            out_ch,
            max_block,
            desc_cap.max(64 * 1024),
        )?;

        let mut writable_ids: Vec<_> = manifest
            .params
            .iter()
            .filter(|p| !p.readonly)
            .map(|p| p.id)
            .collect();
        writable_ids.sort_unstable();
        Ok(Self {
            preset_selection: None,
            writable_ids,
            store,
            memory,
            allocator,
            arena,
            manifest,
            sha256: compiled.sha256.clone(),
            sample_rate,
            max_block,
            in_channels: in_ch,
            out_channels: out_ch,
            process_ticks,
            control_ticks,
            fault: None,
            fn_reset,
            fn_process,
            fn_set_param,
            fn_get_param,
            fn_format_param,
            fn_parse_param,
            fn_get_state,
            fn_set_state,
            setter_only_state: None,
            fn_read_telemetry,
            fn_invoke_tool,
            fn_set_transport,
            fn_set_render_mode,
            fn_set_track_info,
            render_mode: 0,
        })
    }

    /// Tell the core whether it plays in real time or renders offline
    /// (`RENDER_REALTIME` or `RENDER_OFFLINE`). Call it before the first
    /// block and between blocks when the mode changes. A core without
    /// `pact_set_render_mode` is skipped.
    pub fn set_render_mode(&mut self, mode: u32) -> Result<()> {
        ensure!(mode <= RENDER_OFFLINE, "unknown PACT render mode {mode}");
        self.render_mode = mode;
        let Some(set) = self.fn_set_render_mode.clone() else {
            return Ok(());
        };
        self.store.set_epoch_deadline(self.control_ticks);
        let status = set
            .call(&mut self.store, mode)
            .map_err(|e| self.record_trap("pact_set_render_mode", e))?;
        check_status("pact_set_render_mode", status)
    }

    /// The render mode last given, `RENDER_REALTIME` until then.
    pub fn render_mode(&self) -> u32 {
        self.render_mode
    }

    /// A background renderer can be descheduled while the epoch clock keeps
    /// ticking. Give it the bounded control-call budget without changing the
    /// render mode observed by the guest.
    pub fn use_background_deadline(&mut self) {
        self.process_ticks = self.process_ticks.max(self.control_ticks);
    }

    /// Tell the core about the track it is on: when it opens and whenever
    /// anything about the track changes, between blocks. The record is
    /// only valid during the call. A core without `pact_set_track_info` is
    /// skipped.
    pub fn set_track_info(&mut self, info: &TrackInfo) -> Result<()> {
        let Some(set) = self.fn_set_track_info.clone() else {
            return Ok(());
        };
        let start = self.arena.track_ptr as usize;
        {
            let data = self.memory.data_mut(&mut self.store);
            let slot: &mut [u8; TRACK_INFO_SIZE] = (&mut data[start..start + TRACK_INFO_SIZE])
                .try_into()
                .unwrap();
            info.encode(slot);
        }
        self.store.set_epoch_deadline(self.control_ticks);
        set.call(
            &mut self.store,
            (self.arena.track_ptr, TRACK_INFO_SIZE as u32),
        )
        .map_err(|e| self.record_trap("pact_set_track_info", e))
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    pub fn preset_selection(&self) -> Option<&crate::presets::PresetSelection> {
        self.preset_selection.as_ref()
    }

    fn mark_preset_modified(&mut self) {
        if let Some(selection) = &mut self.preset_selection {
            selection.modified = true;
        }
    }

    pub fn wasm_sha256(&self) -> &str {
        &self.sha256
    }

    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    pub fn max_block(&self) -> u32 {
        self.max_block
    }

    /// Whether the core observes the block's song position via `pact_set_transport`.
    pub fn receives_transport(&self) -> bool {
        self.fn_set_transport.is_some()
    }

    pub fn input_channels(&self) -> u32 {
        self.in_channels
    }

    pub fn output_channels(&self) -> u32 {
        self.out_channels
    }

    pub fn fault(&self) -> Option<&str> {
        self.fault.as_deref()
    }

    pub fn reset(&mut self) -> Result<()> {
        self.store.set_epoch_deadline(self.control_ticks);
        self.fn_reset
            .call(&mut self.store, ())
            .map_err(|e| self.record_trap("pact_reset", e))?;
        self.fault = None;
        Ok(())
    }

    /// Exact byte size of guest DSP state in linear memory for contextual seek
    /// checkpoints (`0..io_base` for host-arena modules).
    pub fn snapshot_len(&self) -> usize {
        let total = self.memory.data_size(&self.store);
        match self.allocator {
            Allocator::HostArena { base } => (base as usize).min(total),
            Allocator::GuestAlloc(_) => total,
        }
    }

    /// Capture an immutable byte image of guest linear memory (off the audio thread).
    pub fn snapshot_memory(&self) -> Vec<u8> {
        let len = self.snapshot_len();
        self.memory.data(&self.store)[..len].to_vec()
    }

    /// Restore a previously captured guest linear-memory snapshot in-place with
    /// zero heap allocation, zero locks, and zero Wasm calls (audio-callback safe).
    pub fn restore_memory(&mut self, image: &[u8]) {
        let data = self.memory.data_mut(&mut self.store);
        if data.len() >= image.len() {
            data[..image.len()].copy_from_slice(image);
            self.fault = None;
        }
    }

    /// Real-time safe block processing. Performs zero heap allocations on the
    /// hot path and latches any Wasm trap, timeout, or non-finite output safely.
    pub fn process(
        &mut self,
        inputs: &[&[f32]],
        outputs: &mut [&mut [f32]],
        frames: usize,
        events: &[Event],
        transport: &Transport,
    ) -> Result<()> {
        let result = self.process_inner(inputs, outputs, frames, events, transport);
        if result.is_err() {
            for ch in outputs {
                let n = frames.min(ch.len());
                ch[..n].fill(0.0);
            }
        }
        result
    }

    fn validate_block(
        &self,
        inputs: usize,
        outputs: usize,
        frames: usize,
        events: &[Event],
    ) -> Result<()> {
        if let Some(reason) = &self.fault {
            bail!("PACT instance faulted: {reason}");
        }
        ensure!(
            frames <= self.max_block as usize,
            "block size {frames} exceeds max_block {}",
            self.max_block
        );
        ensure!(
            inputs == self.in_channels as usize,
            "expected {} input channels, got {inputs}",
            self.in_channels,
        );
        ensure!(
            outputs == self.out_channels as usize,
            "expected {} output channels, got {outputs}",
            self.out_channels,
        );
        ensure!(
            events.len() <= MAX_EVENTS_PER_BLOCK,
            "event count {} exceeds limit {MAX_EVENTS_PER_BLOCK}",
            events.len()
        );
        Ok(())
    }

    /// Process an interleaved stereo effect in place. Convert directly between
    /// mixer frames and the guest's two planes, silencing the block on error.
    pub fn process_stereo(
        &mut self,
        audio: &mut [[f32; 2]],
        events: &[Event],
        transport: &Transport,
    ) -> Result<()> {
        let result = self.process_stereo_inner(audio, events, transport);
        if result.is_err() {
            audio.fill([0.; 2]);
        }
        result
    }

    fn process_stereo_inner(
        &mut self,
        audio: &mut [[f32; 2]],
        events: &[Event],
        transport: &Transport,
    ) -> Result<()> {
        let frames = audio.len();
        self.validate_block(2, 2, frames, events)?;
        if frames == 0 {
            return Ok(());
        }
        let stride = frames * 4;
        let start = self.arena.in_ptr as usize;
        let data = self.memory.data_mut(&mut self.store);
        let (left, right) = data[start..start + 2 * stride].split_at_mut(stride);
        let left = left.as_chunks_mut::<4>().0;
        let right = right.as_chunks_mut::<4>().0;
        for (i, &[l, r]) in audio.iter().enumerate() {
            left[i] = l.to_le_bytes();
            right[i] = r.to_le_bytes();
        }

        self.run_guest(frames, events, transport)?;
        let start = self.arena.out_ptr as usize;
        let data = self.memory.data(&self.store);
        let (left, right) = data[start..start + 2 * stride].split_at(stride);
        let left = left.as_chunks::<4>().0;
        let right = right.as_chunks::<4>().0;
        let mut invalid = false;
        for (i, frame) in audio.iter_mut().enumerate() {
            let l = output_sample(left[i]);
            let r = output_sample(right[i]);
            invalid |= !l.is_finite() | !r.is_finite();
            *frame = [l, r];
        }
        if invalid {
            for channel in 0..2 {
                if let Some(s) = audio
                    .iter()
                    .map(|frame| frame[channel])
                    .find(|s| !s.is_finite())
                {
                    return self.non_finite_output(s);
                }
            }
        }
        Ok(())
    }

    fn process_inner(
        &mut self,
        inputs: &[&[f32]],
        outputs: &mut [&mut [f32]],
        frames: usize,
        events: &[Event],
        transport: &Transport,
    ) -> Result<()> {
        self.validate_block(inputs.len(), outputs.len(), frames, events)?;
        if frames == 0 {
            return Ok(());
        }
        for (c, slice) in inputs.iter().enumerate() {
            ensure!(
                slice.len() >= frames,
                "input channel {c} shorter than {frames}"
            );
        }
        for (c, slice) in outputs.iter().enumerate() {
            ensure!(
                slice.len() >= frames,
                "output channel {c} shorter than {frames}"
            );
        }

        {
            let data = self.memory.data_mut(&mut self.store);
            let stride = frames * 4;
            for (c, slice) in inputs.iter().enumerate() {
                let start = self.arena.in_ptr as usize + c * stride;
                let bytes = &mut data[start..start + frames * 4];
                for (dst, &sample) in bytes
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(&slice[..frames])
                {
                    *dst = sample.to_le_bytes();
                }
            }
        }
        self.run_guest(frames, events, transport)?;
        let data = self.memory.data(&self.store);
        let stride = frames * 4;
        for (c, slice) in outputs.iter_mut().enumerate() {
            let start = self.arena.out_ptr as usize + c * stride;
            if let Some(s) = copy_output(&mut slice[..frames], &data[start..start + stride]) {
                return self.non_finite_output(s);
            }
        }
        Ok(())
    }

    #[cold]
    fn non_finite_output(&mut self, s: f32) -> Result<()> {
        let msg = format!(
            "PACT {} emitted non-finite audio sample ({s})",
            self.manifest.id
        );
        self.fault = Some(msg.clone());
        bail!("{msg}");
    }

    fn run_guest(&mut self, frames: usize, events: &[Event], transport: &Transport) -> Result<()> {
        let mut written = 0;
        if !events.is_empty() {
            let data = self.memory.data_mut(&mut self.store);
            for ev in events {
                if let Event::ParamChange { id, .. } = ev {
                    if self.writable_ids.binary_search(id).is_err() {
                        continue;
                    }
                }
                let start = self.arena.events_ptr as usize + written * EVENT_SIZE;
                written += 1;
                let slot: &mut [u8; EVENT_SIZE] =
                    (&mut data[start..start + EVENT_SIZE]).try_into().unwrap();
                ev.encode(slot);
            }
        }

        self.store.set_epoch_deadline(self.process_ticks);
        if let Some(set_transport) = &self.fn_set_transport {
            let offline = pact_spec::transport_flags::IS_OFFLINE;
            let mut record = *transport;
            record.flags &= !offline;
            if self.render_mode == RENDER_OFFLINE {
                record.flags |= offline;
            }
            let start = self.arena.transport_ptr as usize;
            let data = self.memory.data_mut(&mut self.store);
            let slot: &mut [u8; TRANSPORT_SIZE] = (&mut data[start..start + TRANSPORT_SIZE])
                .try_into()
                .unwrap();
            record.encode(slot);
            set_transport
                .call(
                    &mut self.store,
                    (self.arena.transport_ptr, TRANSPORT_SIZE as u32),
                )
                .map_err(|e| self.record_trap("pact_set_transport", e))?;
        }

        let status = self
            .fn_process
            .call(
                &mut self.store,
                (
                    self.arena.in_ptr,
                    self.arena.out_ptr,
                    frames as u32,
                    self.arena.events_ptr,
                    written as u32,
                ),
            )
            .map_err(|e| self.record_trap("pact_process", e))?;
        if status < 0 {
            let err = format!(
                "PACT {}: {}",
                self.manifest.id,
                status_message("pact_process", status)
            );
            self.fault = Some(err.clone());
            bail!("{err}");
        }

        Ok(())
    }

    pub fn set_param(&mut self, id: u32, value: f64) -> Result<()> {
        let param = self
            .manifest
            .param_by_id(id)
            .with_context(|| format!("unknown parameter id {id}"))?;
        ensure!(!param.readonly, "parameter {} is read-only", param.key);
        ensure!(value.is_finite(), "non-finite parameter value for {id}");
        let clamped = value.clamp(param.min, param.max);
        self.store.set_epoch_deadline(self.control_ticks);
        self.fn_set_param
            .call(&mut self.store, (id, clamped))
            .map_err(|e| self.record_trap("pact_set_param", e))?;
        self.mark_preset_modified();
        Ok(())
    }

    pub fn set_param_by_key(&mut self, key: &str, value: f64) -> Result<()> {
        let id = self
            .manifest
            .param_by_key(key)
            .with_context(|| format!("unknown parameter key {key:?}"))?
            .id;
        self.set_param(id, value)
    }

    pub fn get_param(&mut self, id: u32) -> Result<f64> {
        ensure!(
            self.manifest.param_by_id(id).is_some(),
            "unknown parameter id {id}"
        );
        self.store.set_epoch_deadline(self.control_ticks);
        let v = self
            .fn_get_param
            .call(&mut self.store, id)
            .map_err(|e| self.record_trap("pact_get_param", e))?;
        ensure!(v.is_finite(), "plugin returned non-finite parameter {id}");
        Ok(v)
    }

    pub fn format_param(&mut self, id: u32, value: f64) -> Result<String> {
        let param = self
            .manifest
            .param_by_id(id)
            .with_context(|| format!("unknown parameter id {id}"))?
            .clone();
        if let Some(format_fn) = self.fn_format_param.clone() {
            let cap = self.arena.ctrl_cap.min(MAX_FORMAT_BYTES as u32);
            self.store.set_epoch_deadline(self.control_ticks);
            let n = format_fn
                .call(&mut self.store, (id, value, self.arena.ctrl_ptr, cap))
                .map_err(|e| self.record_trap("pact_format_param", e))?;
            if n > 0 && (n as u32) <= cap {
                let bytes = read_guest(&self.store, &self.memory, self.arena.ctrl_ptr, n as usize)?;
                if let Ok(text) = String::from_utf8(bytes) {
                    return Ok(text);
                }
            }
        }
        Ok(param.format_default(value))
    }

    pub fn parse_param(&mut self, id: u32, text: &str) -> Result<Option<f64>> {
        let param = self
            .manifest
            .param_by_id(id)
            .with_context(|| format!("unknown parameter id {id}"))?
            .clone();
        if let Some(parse_fn) = self.fn_parse_param.clone() {
            let raw = text.as_bytes();
            ensure!(raw.len() <= MAX_FORMAT_BYTES, "parameter text too long");
            self.ensure_ctrl_cap((raw.len() + 16) as u32)?;
            let val_ptr = self.arena.ctrl_ptr;
            let text_ptr = val_ptr + 8;
            write_guest(&mut self.store, &self.memory, text_ptr, raw)?;
            self.store.set_epoch_deadline(self.control_ticks);
            let status = parse_fn
                .call(&mut self.store, (id, text_ptr, raw.len() as u32, val_ptr))
                .map_err(|e| self.record_trap("pact_parse_param", e))?;
            if status >= 0 {
                let bytes = read_guest(&self.store, &self.memory, val_ptr, 8)?;
                let val = f64::from_le_bytes(bytes.try_into().unwrap());
                if val.is_finite() {
                    return Ok(Some(val.clamp(param.min, param.max)));
                }
            }
        }
        Ok(text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(param.min, param.max)))
    }

    /// Read structured JSON state. If the plugin exports `op_get_state`, returns
    /// its structured JSON directly; otherwise synthesizes `{"params": {...}}`.
    pub fn get_state(&mut self) -> Result<Value> {
        if let Some(get_state) = self.fn_get_state.clone() {
            self.store.set_epoch_deadline(self.control_ticks);
            let needed = get_state
                .call(&mut self.store, (0, 0))
                .map_err(|e| self.record_trap("pact_get_state", e))?;
            check_status("pact_get_state", needed)?;
            ensure!(
                (needed as usize) <= MAX_STATE_BYTES,
                "PACT state size {needed} exceeds limit {MAX_STATE_BYTES}"
            );
            if needed == 0 {
                return Ok(json!({}));
            }
            self.ensure_ctrl_cap(needed as u32)?;
            self.store.set_epoch_deadline(self.control_ticks);
            let written = get_state
                .call(&mut self.store, (self.arena.ctrl_ptr, needed as u32))
                .map_err(|e| self.record_trap("pact_get_state", e))?;
            ensure!(
                written == needed,
                "PACT `pact_get_state` size mismatch ({written} vs {needed})"
            );
            let bytes = read_guest(
                &self.store,
                &self.memory,
                self.arena.ctrl_ptr,
                written as usize,
            )?;
            let parsed: Value = serde_json::from_slice(&bytes)
                .context("invalid JSON returned by pact_get_state")?;
            return Ok(parsed);
        }

        Ok(json!({ "params": self.writable_params()? }))
    }

    /// Capture a sound for a song or preset. A core that only reads patches
    /// needs its last supplied patch verbatim. A core without a setter can
    /// only restore its writable controls, even if it exports telemetry.
    pub fn snapshot_sound(
        &mut self,
        last_state: Option<&Value>,
    ) -> Result<(Value, Map<String, Value>)> {
        let params = self.writable_params()?;
        let state = match (self.fn_set_state.is_some(), self.fn_get_state.is_some()) {
            (true, true) => self.get_state()?,
            (true, false) => match &self.setter_only_state {
                Some(bytes) => serde_json::from_slice(bytes)?,
                None => last_state.cloned().unwrap_or(Value::Null),
            },
            (false, _) => json!({"params":params}),
        };
        if !state.is_null() {
            pact_spec::preset::validate_state(&state).map_err(anyhow::Error::msg)?;
        }
        Ok((state, params))
    }

    /// Values the host can write back on a fresh instance. Read-only
    /// measurements remain available through get_param for inspection.
    pub fn writable_params(&mut self) -> Result<Map<String, Value>> {
        let mut params = Map::new();
        for index in 0..self.manifest.params.len() {
            let p = &self.manifest.params[index];
            if !p.readonly {
                let value = self.get_param(p.id)?;
                let p = &self.manifest.params[index];
                let value = pact_spec::preset::canonical_readback(p, value);
                params.insert(p.key.clone(), json!(value));
            }
        }
        Ok(params)
    }

    /// Older host snapshots included read-only outputs. Only interpret
    /// host-generated state here. Plugin-defined state remains opaque.
    pub fn restore_state(&mut self, state: &Value) -> Result<()> {
        if self.fn_set_state.is_some() {
            return self.set_state(state);
        }
        self.apply_params(state, true)
    }

    /// Apply structured JSON state directly. Uses `op_set_state` if exported;
    /// otherwise applies any `"params"` map by parameter key.
    pub fn set_state(&mut self, state: &Value) -> Result<()> {
        if let Some(set_state) = self.fn_set_state.clone() {
            let encoded = serde_json::to_vec(state)?;
            ensure!(
                encoded.len() <= MAX_STATE_BYTES,
                "PACT state size {} exceeds limit {MAX_STATE_BYTES}",
                encoded.len()
            );
            self.ensure_ctrl_cap(encoded.len().max(1) as u32)?;
            write_guest(&mut self.store, &self.memory, self.arena.ctrl_ptr, &encoded)?;
            self.store.set_epoch_deadline(self.control_ticks);
            let status = set_state
                .call(&mut self.store, (self.arena.ctrl_ptr, encoded.len() as u32))
                .map_err(|e| self.record_trap("pact_set_state", e))?;
            check_status("pact_set_state", status)?;
            if self.fn_get_state.is_none() {
                self.setter_only_state = Some(encoded);
            }
        } else {
            self.apply_params(state, false)?;
        }
        self.mark_preset_modified();
        Ok(())
    }

    fn apply_params(&mut self, state: &Value, restoring: bool) -> Result<()> {
        if let Some(map) = state.get("params").and_then(Value::as_object) {
            for (key, val) in map {
                if self.manifest.param_by_key(key).is_some_and(|p| p.readonly) {
                    ensure!(restoring, "parameter {key} is read-only");
                    continue;
                }
                if let Some(num) = val.as_f64() {
                    self.set_param_by_key(key, num)?;
                }
            }
        }
        Ok(())
    }

    /// Read live numeric telemetry (meters, curves, scopes, active voices).
    pub fn read_telemetry(&mut self, id: u32) -> Result<Vec<f32>> {
        let index = self
            .manifest
            .telemetry
            .iter()
            .position(|t| t.id == id)
            .with_context(|| format!("unknown telemetry id {id}"))?;
        let mut out = vec![0.; self.manifest.telemetry[index].len as usize];
        if self.fn_read_telemetry.is_some() {
            let count = self
                .read_stream(index, &mut out, self.control_ticks)
                .map_err(|e| self.record_trap("pact_read_telemetry", e))?;
            check_status("pact_read_telemetry", count)?;
            out.truncate(count as usize);
        }
        Ok(out)
    }

    /// Best-effort read between blocks by index in the instance manifest.
    /// An optional display failure retires that stream without latching
    /// an audio fault. Use the watchdog even for short meter reads.
    pub fn read_telemetry_into(&mut self, index: usize, out: &mut [f32]) -> Option<usize> {
        let n = self
            .read_stream(index, out, self.process_ticks.min(2))
            .ok()?;
        usize::try_from(n).ok()
    }

    fn read_stream(&mut self, index: usize, out: &mut [f32], ticks: u64) -> wasmtime::Result<i32> {
        let Some(read) = self.fn_read_telemetry.as_ref() else {
            return Ok(ERR_UNSUPPORTED);
        };
        let Some(spec) = self.manifest.telemetry.get(index) else {
            return Ok(ERR_NOT_FOUND);
        };
        let cap = out.len().min(spec.len as usize).min(MAX_TELEMETRY_FLOATS);
        if cap == 0 || cap * 4 > self.arena.ctrl_cap as usize {
            return Ok(ERR_BUFFER_TOO_SMALL);
        }
        self.store.set_epoch_deadline(ticks);
        let count = read.call(&mut self.store, (spec.id, self.arena.ctrl_ptr, cap as u32))?;
        if count <= 0 {
            return Ok(count);
        }
        if count as usize > cap {
            return Ok(ERR_INVALID_ARG);
        }
        let start = self.arena.ctrl_ptr as usize;
        let bytes = &self.memory.data(&self.store)[start..start + count as usize * 4];
        for (sample, &chunk) in out.iter_mut().zip(bytes.as_chunks::<4>().0) {
            let v = f32::from_le_bytes(chunk);
            *sample = if v.is_finite() { v } else { 0.0 };
        }
        Ok(count)
    }

    /// Invoke an AI-native semantic tool exposed by this plugin.
    pub fn invoke_tool(&mut self, name: &str, args: &Value) -> Result<Value> {
        ensure!(
            self.manifest.tools.iter().any(|t| t.name == name),
            "unknown plugin tool {name:?}"
        );
        let invoke = self
            .fn_invoke_tool
            .clone()
            .context("plugin declares tools but does not export `pact_invoke_tool`")?;
        let name_bytes = name.as_bytes();
        let args_bytes = serde_json::to_vec(args)?;
        let in_total = name_bytes.len() + args_bytes.len() + 16;
        ensure!(in_total <= MAX_TOOL_BYTES, "tool arguments exceed limit");

        self.ensure_ctrl_cap(in_total as u32)?;
        let name_ptr = self.arena.ctrl_ptr;
        let args_ptr = align_up(name_ptr + name_bytes.len() as u32, 8)?;
        write_guest(&mut self.store, &self.memory, name_ptr, name_bytes)?;
        write_guest(&mut self.store, &self.memory, args_ptr, &args_bytes)?;

        self.store.set_epoch_deadline(self.control_ticks);
        let needed = invoke
            .call(
                &mut self.store,
                (
                    name_ptr,
                    name_bytes.len() as u32,
                    args_ptr,
                    args_bytes.len() as u32,
                    0,
                    0,
                ),
            )
            .map_err(|e| self.record_trap("pact_invoke_tool", e))?;
        check_status("pact_invoke_tool", needed)?;
        ensure!(
            (needed as usize) <= MAX_TOOL_BYTES,
            "tool response size {needed} exceeds limit {MAX_TOOL_BYTES}"
        );
        if needed == 0 {
            self.mark_preset_modified();
            return Ok(json!({}));
        }

        let out_offset = align_up(args_ptr - self.arena.ctrl_ptr + args_bytes.len() as u32, 8)?;
        self.ensure_ctrl_cap(out_offset + needed as u32)?;
        // SAFETY: Re-write inputs in case ctrl_ptr relocated under `GuestAlloc`.
        let name_ptr = self.arena.ctrl_ptr;
        let args_ptr = align_up(name_ptr + name_bytes.len() as u32, 8)?;
        let out_ptr = self.arena.ctrl_ptr + out_offset;
        write_guest(&mut self.store, &self.memory, name_ptr, name_bytes)?;
        write_guest(&mut self.store, &self.memory, args_ptr, &args_bytes)?;

        self.store.set_epoch_deadline(self.control_ticks);
        let written = invoke
            .call(
                &mut self.store,
                (
                    name_ptr,
                    name_bytes.len() as u32,
                    args_ptr,
                    args_bytes.len() as u32,
                    out_ptr,
                    needed as u32,
                ),
            )
            .map_err(|e| self.record_trap("pact_invoke_tool", e))?;
        ensure!(
            written == needed,
            "PACT `pact_invoke_tool` size mismatch ({written} vs {needed})"
        );
        let bytes = read_guest(&self.store, &self.memory, out_ptr, written as usize)?;
        let value =
            serde_json::from_slice(&bytes).context("invalid JSON returned by pact_invoke_tool")?;
        self.mark_preset_modified();
        Ok(value)
    }

    fn ensure_ctrl_cap(&mut self, required: u32) -> Result<()> {
        if required <= self.arena.ctrl_cap {
            return Ok(());
        }
        let next_cap = required.next_power_of_two().max(64 * 1024);
        match &self.allocator {
            Allocator::HostArena { .. } => {
                let end = self
                    .arena
                    .ctrl_ptr
                    .checked_add(next_cap)
                    .context("control buffer overflow")?;
                grow_to(&mut self.store, &self.memory, end as usize)?;
                self.arena.ctrl_cap = next_cap;
            }
            Allocator::GuestAlloc(alloc) => {
                self.store.set_epoch_deadline(self.control_ticks);
                let ptr = wt(
                    alloc.call(&mut self.store, next_cap),
                    "trap inside `pact_alloc`",
                )?;
                ensure!(
                    ptr != 0
                        && (ptr as usize + next_cap as usize) <= self.memory.data_size(&self.store),
                    "guest `pact_alloc` returned invalid pointer"
                );
                self.arena.ctrl_ptr = ptr;
                self.arena.ctrl_cap = next_cap;
            }
        }
        Ok(())
    }

    fn record_trap(&mut self, op: &str, err: wasmtime::Error) -> anyhow::Error {
        let msg = if err
            .downcast_ref::<wasmtime::Trap>()
            .is_some_and(|t| *t == wasmtime::Trap::Interrupt)
        {
            format!(
                "PACT {} timed out in {op} (possible infinite loop)",
                self.manifest.id
            )
        } else {
            format!("PACT {} trapped in {op}: {err:#}", self.manifest.id)
        };
        self.fault = Some(msg.clone());
        anyhow::anyhow!(msg)
    }
}

/// Preserve both signed zeros and flush only subnormals.
fn output_sample(raw: [u8; 4]) -> f32 {
    let s = f32::from_le_bytes(raw);
    if s.is_subnormal() {
        0.0
    } else {
        s
    }
}

/// Aggregate invalid samples so the common path can vectorize, then locate the first fault on error.
fn copy_output(dst: &mut [f32], bytes: &[u8]) -> Option<f32> {
    debug_assert_eq!(bytes.len(), std::mem::size_of_val(dst));
    let mut invalid = false;
    for (sample, &raw) in dst.iter_mut().zip(bytes.as_chunks::<4>().0) {
        *sample = output_sample(raw);
        invalid |= !sample.is_finite();
    }
    if invalid {
        return dst.iter().copied().find(|s| !s.is_finite());
    }
    None
}

#[test]
fn output_copy_preserves_normal_samples_and_signed_zero_and_reports_first_fault() {
    let samples = [
        0.,
        -0.,
        f32::MIN_POSITIVE,
        -f32::MIN_POSITIVE,
        f32::from_bits(1),
        f32::from_bits(0x807f_ffff),
        f32::MAX,
        f32::MIN,
        1.5,
    ];
    let mut bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
    let mut out = [1.; 9];
    assert!(copy_output(&mut out, &bytes).is_none());
    let mut expected = samples;
    expected[4..6].fill(0.);
    assert_eq!(out.map(f32::to_bits), expected.map(f32::to_bits));
    bytes[32..].copy_from_slice(&f32::NAN.to_le_bytes());
    assert!(copy_output(&mut out, &bytes).unwrap().is_nan());
    bytes[4..8].copy_from_slice(&f32::NEG_INFINITY.to_le_bytes());
    assert_eq!(copy_output(&mut out, &bytes), Some(f32::NEG_INFINITY));
}

fn grow_to(store: &mut Store<SandboxState>, memory: &Memory, end_bytes: usize) -> Result<()> {
    let cur = memory.data_size(&*store);
    if end_bytes <= cur {
        return Ok(());
    }
    let pages = (end_bytes - cur).div_ceil(WASM_PAGE) as u64;
    wt(
        memory.grow(store, pages),
        "PACT linear memory limit exceeded",
    )?;
    Ok(())
}

fn reserve_temp(
    store: &mut Store<SandboxState>,
    memory: &Memory,
    allocator: &Allocator,
    size: u32,
) -> Result<u32> {
    match allocator {
        Allocator::HostArena { base } => {
            let ptr = align_up(*base, 16)?;
            grow_to(store, memory, ptr as usize + size as usize)?;
            Ok(ptr)
        }
        Allocator::GuestAlloc(alloc) => {
            let ptr = wt(alloc.call(&mut *store, size), "trap inside `pact_alloc`")?;
            ensure!(
                ptr != 0 && (ptr as usize + size as usize) <= memory.data_size(&*store),
                "guest `pact_alloc` returned invalid pointer"
            );
            Ok(ptr)
        }
    }
}

fn allocate_arena(
    store: &mut Store<SandboxState>,
    memory: &Memory,
    allocator: &Allocator,
    in_ch: u32,
    out_ch: u32,
    max_block: u32,
    ctrl_cap: u32,
) -> Result<AudioArena> {
    let in_bytes = in_ch
        .checked_mul(max_block)
        .and_then(|n| n.checked_mul(4))
        .context("input buffer overflow")?;
    let out_bytes = out_ch
        .checked_mul(max_block)
        .and_then(|n| n.checked_mul(4))
        .context("output buffer overflow")?;
    let events_bytes = (MAX_EVENTS_PER_BLOCK * EVENT_SIZE) as u32;
    let layout = |base: u32| -> Result<AudioArena> {
        let in_ptr = align_up(base, 16)?;
        let out_ptr = align_up(in_ptr + in_bytes, 16)?;
        let events_ptr = align_up(out_ptr + out_bytes, 16)?;
        // SAFETY: HostArena grows the control region in place. No fixed record
        //   may follow it, including transport retained between calls.
        let transport_ptr = align_up(events_ptr + events_bytes, 16)?;
        let track_ptr = align_up(transport_ptr + TRANSPORT_SIZE as u32, 16)?;
        let ctrl_ptr = align_up(track_ptr + TRACK_INFO_SIZE as u32, 16)?;
        Ok(AudioArena {
            in_ptr,
            out_ptr,
            events_ptr,
            ctrl_ptr,
            ctrl_cap,
            transport_ptr,
            track_ptr,
        })
    };

    match allocator {
        Allocator::HostArena { base } => {
            let arena = layout(*base)?;
            let end = arena
                .ctrl_ptr
                .checked_add(ctrl_cap)
                .context("audio arena overflow")?;
            grow_to(store, memory, end as usize)?;
            Ok(arena)
        }
        Allocator::GuestAlloc(alloc) => {
            let total = in_bytes
                .saturating_add(out_bytes)
                .saturating_add(events_bytes)
                .saturating_add(ctrl_cap)
                .saturating_add((TRANSPORT_SIZE + TRACK_INFO_SIZE) as u32)
                .saturating_add(128);
            let base = wt(alloc.call(&mut *store, total), "trap inside `pact_alloc`")?;
            ensure!(
                base != 0 && (base as usize + total as usize) <= memory.data_size(&*store),
                "guest `pact_alloc` returned invalid arena pointer"
            );
            layout(base)
        }
    }
}

fn read_guest(
    store: &Store<SandboxState>,
    memory: &Memory,
    ptr: u32,
    len: usize,
) -> Result<Vec<u8>> {
    let start = ptr as usize;
    let end = start.checked_add(len).context("guest slice overflow")?;
    let data = memory.data(store);
    ensure!(end <= data.len(), "guest memory read out of bounds");
    Ok(data[start..end].to_vec())
}

fn write_guest(
    store: &mut Store<SandboxState>,
    memory: &Memory,
    ptr: u32,
    bytes: &[u8],
) -> Result<()> {
    let start = ptr as usize;
    let end = start
        .checked_add(bytes.len())
        .context("guest write overflow")?;
    let data = memory.data_mut(store);
    ensure!(end <= data.len(), "guest memory write out of bounds");
    data[start..end].copy_from_slice(bytes);
    Ok(())
}

fn status_message(op: &str, code: i32) -> String {
    let label = match code {
        ERR_INVALID_ARG => "invalid argument",
        ERR_NOT_FOUND => "not found",
        ERR_BUFFER_TOO_SMALL => "buffer too small",
        ERR_INTERNAL => "internal plugin error",
        ERR_UNSUPPORTED => "unsupported operation",
        _ => "plugin error",
    };
    format!("{op} failed ({code}: {label})")
}

fn check_status(op: &str, code: i32) -> Result<()> {
    if code < 0 {
        bail!("PACT {}", status_message(op, code));
    }
    Ok(())
}

#[test]
fn background_render_survives_a_scheduling_gap_but_still_has_a_deadline() -> Result<()> {
    let bundle =
        serde_json::from_slice(include_bytes!("../../../tests/fixtures/pact/acid-sub.pact"))?;
    let config = crate::HostConfig::default();
    let engine = crate::PactEngine::new(config)?;
    let core = engine.compile_bundle(&bundle)?;
    let mut plugin = core.instantiate(48_000., 128, None, None)?;
    let process_after_gap = |plugin: &mut PactInstance, ticks: u64| -> Result<()> {
        let clock = core.engine.clone();
        let advance = wasmtime::Func::wrap(&mut plugin.store, move |_: u32, _: u32| {
            for _ in 0..ticks {
                clock.increment_epoch();
            }
        });
        plugin.fn_set_transport = Some(advance.typed(&plugin.store).unwrap());
        plugin.process(
            &[],
            &mut [&mut [0.; 128], &mut [0.; 128]],
            128,
            &[],
            &Transport::default(),
        )
    };
    let gap = config.process_ticks() + 1;
    let live = process_after_gap(&mut plugin, gap).unwrap_err();
    assert!(live.to_string().contains("timed out"), "{live:#}");
    plugin.reset()?;
    plugin.use_background_deadline();
    process_after_gap(&mut plugin, gap)?;
    assert_eq!(plugin.render_mode(), pact_spec::abi::RENDER_REALTIME);
    let runaway = process_after_gap(&mut plugin, config.control_ticks() + 1).unwrap_err();
    assert!(runaway.to_string().contains("timed out"), "{runaway:#}");
    Ok(())
}

#[test]
fn a_broken_optional_display_does_not_latch_an_audio_fault() -> Result<()> {
    let bundle =
        serde_json::from_slice(include_bytes!("../../../tests/fixtures/pact/acid-sub.pact"))?;
    let engine = crate::PactEngine::new(crate::HostConfig::default())?;
    let core = engine.compile_bundle(&bundle)?;
    let mut plugin = core.instantiate(48_000., 128, None, None)?;
    for trap in [false, true] {
        let faulty = wasmtime::Func::wrap(
            &mut plugin.store,
            move |_: u32, _: u32, _: u32| -> wasmtime::Result<i32> {
                if trap {
                    Err(wasmtime::Trap::UnreachableCodeReached.into())
                } else {
                    Ok(i32::MAX)
                }
            },
        );
        plugin.fn_read_telemetry = Some(faulty.typed(&plugin.store).unwrap());
        assert_eq!(plugin.read_telemetry_into(0, &mut [0.; 2]), None);
        assert!(plugin.fault().is_none());
        plugin.process(
            &[],
            &mut [&mut [0.; 32], &mut [0.; 32]],
            32,
            &[],
            &Transport::default(),
        )?;
    }
    Ok(())
}
