# Portable Audio Core Technology (PACT) v1 Specification

**Status:** Draft v1 (implemented in `pact-spec`, `pact-host`)
**Scope** — Portable WebAssembly (`wasm32`) audio plugins, their host interface, and the controls that expose their sound to musicians and agents.

---

## 1. Design Goals

1. **Vibe-Code & Sandbox Safe:** Every DSP core runs inside a strict `wasm32` Cranelift JIT sandbox. Out-of-bounds memory access, integer divide-by-zero, infinite loops (epoch watchdog), memory bombs (`ResourceLimiter`), and `NaN`/denormal outputs are trapped or sanitized without ever crashing the host DAW or glitching the OS audio thread.
2. **Language-independent DSP.** A plugin author can use any toolchain that produces a `wasm32` module conforming to the PACT ABI. The module exposes its manifest through `pact_describe`. Musicians can load and play the compiled bundle without installing the author's toolchain.
3. **Optional Project Portability (`redistributable` & `CoreRef`):**
   - When `redistributable: true` (default for custom, open, vibe-coded, and promo cores), the self-contained `.pact` bundle embeds directly inside a DAW project (e.g., `Plugins/<slug>.pact` inside `.phlp`) and plays bit-identically on Windows, macOS, and Linux with zero installation.
   - When `redistributable: false` (commercial/licensed indie cores installed locally), hosts store a lightweight `CoreRef` (`id`, `version`, `wasm_sha256`, optional `frozen_stem`) instead of copying the binary into shared projects.
4. **Deterministic & Bit-Identical:** For the same inputs, host information and parameters, a core produces bit-identical output in live playback, offline rendering and on every OS, whatever block sizes the host chooses. This rests on `NaN` canonicalization, the deterministic `"pact_math"` imports, no wall clock or WASI, and the per-frame position rule of §4.4. A core that changes its DSP between the realtime and offline render modes (§4.5) gives up identity between those modes by design, so a host that compares a performance with a render renders it in the same mode.
5. **Host-rendered controls.** Every PACT v1 bundle MUST include a validated `theme` and MAY include a faceplate in `ui`. Both use data the host can inspect without running a graphical toolkit inside the DSP core. A host can generate controls from the manifest when `ui` is absent.

---

## 2. Sandbox & Permitted Host Imports

A valid PACT v1 `.wasm` module:
- **MUST NOT** import WASI (`wasi_snapshot_preview1`, etc.), filesystem, sockets, threads, or clocks.
- **MAY ONLY** import deterministic pure-math functions from the `"pact_math"` module:
  - `f32`: `sin_f32`, `cos_f32`, `tan_f32`, `tanh_f32`, `exp_f32`, `exp2_f32`, `ln_f32`, `log2_f32`, `pow_f32`
  - `f64`: `sin_f64`, `cos_f64`, `tan_f64`, `tanh_f64`, `exp_f64`, `ln_f64`, `pow_f64`
- **MUST** export linear memory named `"memory"`.
- **Limits:** `MAX_WASM_BYTES = 16 MiB`, `DEFAULT_MAX_MEMORY_BYTES = 16 MiB`, `MAX_BLOCK_FRAMES = 4096`, `MAX_EVENTS_PER_BLOCK = 4096`, `MAX_CHANNELS = 64`.

---

## 3. Binary C-ABI v1 Exports

### Required Exports

| Symbol | Signature (`wasm32`) | Semantics |
| --- | --- | --- |
| `memory` | exported linear memory | Shared audio/event/JSON buffer memory. |
| `pact_abi_version` | `() -> u32` | MUST return `1`. |
| `pact_io_base` | `() -> u32` | Byte offset where host-owned I/O arena starts (8-byte aligned). A core that exports `pact_alloc` need not export it. |
| `pact_describe` | `(out_ptr: u32, out_cap: u32) -> i32` | If `out_cap < len`, return required byte length `len` without writing; otherwise write UTF-8 PACT `Manifest` JSON into `out_ptr` and return `len`. |
| `pact_init` | `(sample_rate: f64, max_block_frames: u32, in_channels: u32, out_channels: u32) -> i32` | Initialize DSP state for `sample_rate`, `max_block_frames`, and active channel counts. Return `0` on success. |
| `pact_reset` | `() -> ()` | Clear filter/delay/voice state for seek/restart determinism. |
| `pact_process` | `(in_ptr: u32, out_ptr: u32, frames: u32, ev_ptr: u32, ev_count: u32) -> i32` | Process planar non-interleaved `f32` buffers (`ch * frames * 4` bytes) and `ev_count` packed 24-byte events (§5). Return `0` on success. |
| `pact_set_param` | `(id: u32, value: f64) -> ()` | Set parameter `id` to plain `value` immediately. |
| `pact_get_param` | `(id: u32) -> f64` | Read current plain value of parameter `id`. |

### Optional Exports

| Symbol | Signature (`wasm32`) | Semantics |
| --- | --- | --- |
| `pact_alloc` | `(bytes: u32) -> u32` | Optional allocator for modules managing a heap instead of static `pact_io_base`. The host calls it while it instantiates the core and when a control buffer must grow, never per block. |
| `pact_format_param` | `(id: u32, value: f64, out_ptr: u32, out_cap: u32) -> i32` | Custom human-readable parameter display string (<= 256 bytes). |
| `pact_parse_param` | `(id: u32, in_ptr: u32, in_len: u32, out_val_ptr: u32) -> i32` | Parse user text into plain `f64` written at `out_val_ptr`. |
| `pact_get_state` | `(out_ptr: u32, out_cap: u32) -> i32` | Serialize full structured JSON state (`<= 4 MiB`); if `out_cap < len`, return `len`. |
| `pact_set_state` | `(in_ptr: u32, in_len: u32) -> i32` | Restore full structured JSON state atomically. |
| `pact_read_telemetry` | `(id: u32, out_ptr: u32, max_floats: u32) -> i32` | Copy up to `max_floats` `f32` telemetry values into `out_ptr`; return float count. |
| `pact_invoke_tool` | `(name_ptr: u32, name_len: u32, args_ptr: u32, args_len: u32, out_ptr: u32, out_cap: u32) -> i32` | Run the named plugin tool with UTF-8 JSON arguments and write its UTF-8 JSON reply to `out_ptr`. |
| `pact_set_transport` | `(info_ptr: u32, info_len: u32) -> ()` | Receive the host's transport for the next block, a 128-byte record (§4.2). The record stays valid until the next `pact_set_transport`. |
| `pact_set_render_mode` | `(mode: u32) -> i32` | Learn whether the host plays in real time (`0`) or renders offline (`1`) (§4.5). Return `0`, or `ERR_INVALID_ARG` for an unknown mode. |
| `pact_set_track_info` | `(info_ptr: u32, info_len: u32) -> ()` | Learn about the track the core is on, a 280-byte record (§4.6). The record is valid only during the call. |

A host MUST refuse a core whose optional export has a signature other than the one listed, rather than skip the export.

### ABI Version

`pact_abi_version` names the ABI a core implements. This document defines ABI `1`. A host MUST call `pact_abi_version` before any other export. If the host doesn't implement the version returned, it MUST refuse the core without calling any other export, and SHOULD report both the core's version and its own.

### Error Codes
- `0`: OK
- `-1`: `ERR_INVALID_ARG`
- `-2`: `ERR_NOT_FOUND`
- `-3`: `ERR_BUFFER_TOO_SMALL`
- `-4`: `ERR_INTERNAL`
- `-5`: `ERR_UNSUPPORTED`

---

## 4. Host Information

A host tells a core where it plays: the transport, whether it renders in real time or offline, and the track the core is on. Every value is optional. A host fills in what it knows and says so with flags. A core MUST work when a value is missing.

### 4.1 Call Order and Threads

1. `pact_abi_version`, then `pact_describe` and `pact_init`, as in §3.
2. `pact_set_render_mode`, if exported, before the first `pact_process`.
3. `pact_set_track_info`, if exported and the host knows anything about the track, before the first `pact_process`.
4. For every block: `pact_set_transport`, if exported, then `pact_process`.
5. Whenever the render mode or the track information changes: `pact_set_render_mode` or `pact_set_track_info` again, between two blocks.

A host never calls a core from two threads at once. `pact_reset` keeps the render mode and the track information, so the host need not send them again.

The host places every record in memory it owns: the I/O arena above `pact_io_base`, or a buffer from `pact_alloc` reserved once at instantiation. It never allocates per block.

### 4.2 Transport Record (128 bytes, little-endian)

| Offset | Type | Field | Valid when |
| --- | --- | --- | --- |
| `0` | `u32` | `flags` (below) | always |
| `4` | `u32` | `time_sig_num`: beats per bar, `>= 1` | `HAS_TIME_SIGNATURE` |
| `8` | `u32` | `time_sig_den`: the note value of a beat, `1`, `2`, `4`, `8`, `16` or `32` | `HAS_TIME_SIGNATURE` |
| `12` | `i32` | `bar_number`: the bar containing the block's first frame. The bar starting at quarter note `0` is bar `0`. | `HAS_BAR_POSITION` |
| `16` | `i64` | `sample_pos`: song position in samples at the host sample rate. It can be negative before the song's start and can jump. | always (`0` without a timeline) |
| `24` | `f64` | `tempo` in BPM (quarter notes per minute), positive and finite | `HAS_TEMPO` |
| `32` | `f64` | `ppq_pos`: song position in quarter notes, `0` at the song's start | `HAS_BEATS_TIMELINE` |
| `40` | `f64` | `bar_start_ppq`: start of the bar containing the block's first frame, in quarter notes | `HAS_BAR_POSITION` |
| `48` | `f64` | `seconds`: song position in seconds | `HAS_SECONDS_TIMELINE` |
| `56` | `i64` | `tempo_start_sample`: the sample where the block's tempo took effect, `<= sample_pos` | `HAS_TEMPO` and `HAS_BEATS_TIMELINE` |
| `64` | `f64` | `tempo_start_ppq`: the song position there, in quarter notes | `HAS_TEMPO` and `HAS_BEATS_TIMELINE` |
| `72` | `i64` | `loop_start_sample`: first sample of the loop range | `IS_LOOP_ACTIVE` |
| `80` | `i64` | `loop_end_sample`: first sample after the loop range, greater than the start | `IS_LOOP_ACTIVE` |
| `88` | `f64` | `loop_start_ppq` | `IS_LOOP_ACTIVE` and `HAS_BEATS_TIMELINE` |
| `96` | `f64` | `loop_end_ppq` | `IS_LOOP_ACTIVE` and `HAS_BEATS_TIMELINE` |
| `104` | `f64` | `loop_start_seconds` | `IS_LOOP_ACTIVE` and `HAS_SECONDS_TIMELINE` |
| `112` | `f64` | `loop_end_seconds` | `IS_LOOP_ACTIVE` and `HAS_SECONDS_TIMELINE` |
| `120` | `u32` | reserved, `0` | |
| `124` | `u32` | reserved, `0` | |

| Bit | Flag | Meaning |
| --- | --- | --- |
| `1 << 0` | `HAS_TEMPO` | `tempo` is valid. |
| `1 << 1` | `HAS_BEATS_TIMELINE` | `ppq_pos` is valid. |
| `1 << 2` | `HAS_SECONDS_TIMELINE` | `seconds` is valid. |
| `1 << 3` | `HAS_TIME_SIGNATURE` | `time_sig_num` and `time_sig_den` are valid. |
| `1 << 4` | `HAS_BAR_POSITION` | `bar_start_ppq` and `bar_number` are valid. |
| `1 << 5` | `IS_PLAYING` | The transport runs: the host plays the song or renders it. Clear while it is stopped, even if the core still processes, for example to sound a note the user presses. |
| `1 << 6` | `IS_RECORDING` | The host records during this block. |
| `1 << 7` | `IS_LOOP_ACTIVE` | The transport loops over the loop range. |
| `1 << 8` | `IS_WITHIN_PRE_ROLL` | The block lies in a pre-roll or count-in before the start position. |
| `1 << 9` | `IS_OFFLINE` | The block renders offline. Always the last mode given to `pact_set_render_mode` (§4.5). |

All other bits are `0`, and so is every field whose flag is clear. `info_len` is `128`. A core MUST NOT read past `info_len`.

### 4.3 Blocks and Transport Changes

Every field describes the block's first frame. Within a block the transport only moves forward at the block's tempo. A host MUST end a block, and send a new record, at every frame where anything else happens:
- the tempo or the time signature changes;
- the loop wraps;
- the position jumps;
- playing, recording, looping, pre-roll or the render mode switch on or off.

A host need not end a block at a bar line. A core finds the next bar line from `bar_start_ppq` and the time signature: a bar lasts `time_sig_num * 4 / time_sig_den` quarter notes.

### 4.4 The Position of Every Frame

Frame `f` of a block (`0 <= f < frames`) is at song sample `sample_pos + f`. With `HAS_TEMPO` and `HAS_BEATS_TIMELINE` its position in quarter notes is, in `f64` and in this order:

```text
ppq(f) = tempo_start_ppq + (((sample_pos + f) - tempo_start_sample) as f64) * (tempo / (60.0 * sample_rate))
```

A host MUST set `ppq_pos` to `ppq(0)`. The anchor stays fixed until the tempo changes, so `ppq(f)` is the same however the host splits blocks. A core that needs a per-frame position SHOULD use this formula rather than add up block increments, which round differently for different block sizes.

With `HAS_SECONDS_TIMELINE`, frame `f` is at `seconds + f / sample_rate` seconds. Until the position jumps, `seconds - sample_pos / sample_rate` stays the same, so a core gets the same time for a frame however blocks are split by adding that offset to `(sample_pos + f) / sample_rate`.

### 4.5 Render Mode

| Value | Mode |
| --- | --- |
| `0` | `RENDER_REALTIME`: the output is heard as it is produced, within a real-time deadline. |
| `1` | `RENDER_OFFLINE`: the output is rendered for a file or a bounce, at any speed. |

A core MUST accept both modes. It MAY use them, for example to raise its oversampling offline. A host calls `pact_set_render_mode` before the first block and between blocks whenever the mode changes. Without the call a core assumes `RENDER_REALTIME`. The transport's `IS_OFFLINE` flag always matches the last mode given.

### 4.6 Track Information (280 bytes, little-endian)

| Offset | Type | Field | Valid when |
| --- | --- | --- | --- |
| `0` | `u32` | `flags` (below) | always |
| `4` | `u32` | `kind`: `0` unknown, `1` audio, `2` instrument, `3` bus (a group or submix fed by tracks' outputs), `4` return (an auxiliary bus fed by sends), `5` master (the main output) | always |
| `8` | `u32` | `location`: `0` unknown, `1` the track's instrument (it makes the track's sound), `2` an insert before the track's fader, `3` an insert after it | always |
| `12` | `u8[4]` | `color`: sRGB red, green, blue and alpha (`255` is opaque) | `HAS_COLOR` |
| `16` | `u32` | `channels`: the track's audio channel count | `HAS_CHANNELS` |
| `20` | `u32` | `name_len`: bytes of `name` in use, `<= 256` | `HAS_NAME` |
| `24` | `u8[256]` | `name`: UTF-8, cut by the host at a character boundary, with no terminating `0`. The rest is `0`. | `HAS_NAME` |

| Bit | Flag |
| --- | --- |
| `1 << 0` | `HAS_NAME` |
| `1 << 1` | `HAS_COLOR` |
| `1 << 2` | `HAS_CHANNELS` |

All other bits are `0`. `info_len` is `280`. A host sends the record when it opens the core and again whenever any field changes, for example when the user renames or recolours the track or moves the core to another track. A core copies what it needs during the call. A core on a track the host can't describe receives no call.

### 4.7 Hosts That Know Less

A host without a song timeline, such as a live performance tool, sends `sample_pos` only, as a running sample count, with the `HAS_*` flags clear. A host that never loops, records or pre-rolls never sets those flags. A host without tracks doesn't call `pact_set_track_info`.

### 4.8 Mapping to CLAP and VST3 (informative)

A host that also hosts CLAP or VST3 plugins can fill both from the same source:

| PACT | CLAP | VST3 |
| --- | --- | --- |
| `HAS_TEMPO`, `tempo` | `CLAP_TRANSPORT_HAS_TEMPO`, `tempo` (`tempo_inc = 0`) | `kTempoValid`, `tempo` |
| `HAS_BEATS_TIMELINE`, `ppq_pos` | `CLAP_TRANSPORT_HAS_BEATS_TIMELINE`, `song_pos_beats = round(ppq_pos * 2^31)` | `kProjectTimeMusicValid`, `projectTimeMusic` |
| `HAS_SECONDS_TIMELINE`, `seconds` | `CLAP_TRANSPORT_HAS_SECONDS_TIMELINE`, `song_pos_seconds = round(seconds * 2^31)` | (none) |
| `HAS_TIME_SIGNATURE`, `time_sig_num`, `time_sig_den` | `CLAP_TRANSPORT_HAS_TIME_SIGNATURE`, `tsig_num`, `tsig_denom` | `kTimeSigValid`, `timeSigNumerator`, `timeSigDenominator` |
| `HAS_BAR_POSITION`, `bar_start_ppq`, `bar_number` | `bar_start` (fixed point), `bar_number` | `kBarPositionValid`, `barPositionMusic` |
| `IS_PLAYING`, `IS_RECORDING`, `IS_WITHIN_PRE_ROLL` | `CLAP_TRANSPORT_IS_PLAYING`, `CLAP_TRANSPORT_IS_RECORDING`, `CLAP_TRANSPORT_IS_WITHIN_PRE_ROLL` | `kPlaying`, `kRecording`, (none) |
| `IS_LOOP_ACTIVE` and the loop range | `CLAP_TRANSPORT_IS_LOOP_ACTIVE`, `loop_start_beats`, `loop_end_beats`, `loop_start_seconds`, `loop_end_seconds` | `kCycleActive`, `kCycleValid`, `cycleStartMusic`, `cycleEndMusic` |
| `sample_pos` | (none; `steady_time` is separate) | `projectTimeSamples` |
| render mode | `clap.render` `set(CLAP_RENDER_REALTIME / CLAP_RENDER_OFFLINE)` | `processMode` in `setupProcessing` and in each `ProcessData` |
| track information | `clap.track-info`: `name`, `color`, `audio_channel_count`, `IS_FOR_BUS`, `IS_FOR_RETURN_TRACK`, `IS_FOR_MASTER`, with `changed()` | `IInfoListener::setChannelContextInfos`: `kChannelNameKey`, `kChannelColorKey`, `kChannelPluginLocationKey` |

---

## 5. Packed 24-Byte Binary Event Wire Format

Events passed to `pact_process` are tightly packed, little-endian 24-byte records sorted by `frame`:

| Byte Offset | Type | Field |
| --- | --- | --- |
| `0..4` | `u32` | `frame` (sample offset within current block, `0..frames`) |
| `4..8` | `u32` | `kind`: `1` = NoteOn, `2` = NoteOff, `3` = NoteChoke, `4` = ParamChange, `5` = MidiCc, `6` = PitchBend, `7` = NoteExpression |
| `8..12` | `u32` | `a`: `(channel << 16) \| key` for notes, `(channel << 16) \| cc` for `MidiCc`, `(channel << 16) \| expression` for `NoteExpression`, `channel` for `PitchBend`, `param_id` for `ParamChange` (channel `0..15`, key and cc `0..127`) |
| `12..16` | `i32` | `b`: `note_id` for notes and `NoteExpression`, otherwise `0` |
| `16..24` | `f64` | `value` (`velocity` `0..1`, plain param value, CC `0..1`, pitch bend `-1..1`, or expression value; `0` for `NoteChoke`) |

Expression IDs: `0` volume, `1` pan, `2` tuning in semitones, `3` vibrato, `4` brightness, `5` pressure.

---

## 6. Portable Bundle Format (`.pact`, `pact.bundle/1`)

Decoding checks the package without executing Wasm. When opening a song or using a bundle, the host checks each wrapper against the sandboxed `pact_describe` result, including when the Wasm is cached. The plugin ID, category, audio bus layout, latency, tail and parameter contract must agree. Match parameters by ID and require the same key, kind, bounds, curve, units, labels and behavior flags. A preset may change display names, presentation, order and valid defaults without recompiling the core. A disagreement rejects the bundle before DSP initialization or state restoration.

```json
{
  "format": "pact.bundle/1",
  "manifest": {
    "id": "org.example.acid-sub",
    "name": "Acid Sub",
    "category": "instrument",
    "audio_outputs": [{ "name": "Main", "channels": 2, "main": true }],
    "params": [
      { "id": 0, "key": "filter/cutoff", "name": "Cutoff", "unit": "Hz", "min": 40, "max": 18000, "default": 1200, "curve": "log" },
      { "id": 1, "key": "tone/drive", "name": "Drive", "unit": "dB", "min": 0, "max": 24, "default": 2 }
    ],
    "telemetry": [{ "id": 0, "key": "peak", "name": "Peak", "kind": "meter", "len": 2 }],
    "tools": [{ "name": "brighten", "description": "Raise cutoff and drive", "input_schema": { "type": "object" } }]
  },
  "wasm_sha256": "<64-char lowercase hex SHA-256 of decoded wasm bytes>",
  "wasm_b64": "<standard base64-encoded .wasm binary>",
  "redistributable": true,
  "theme": {
    "id": "org.pact.acid-sub.theme",
    "name": "Acid Sub",
    "palette": { "background": "#191e2a", "background_top": "#0f1219", "panel": "#1d2331", "screen": "#07090e", "border": "#30394d", "accent": "#ff6b2b", "accent_secondary": "#ffc145", "text": "#eef2f8", "muted": "#8a95aa", "warn": "#e25d5d", "meter_low": "#4ec26b", "meter_mid": "#ffc145", "meter_high": "#e25050", "glow": true },
    "default_control": { "cap": "hardware", "sweep_degrees": 270, "arc_width": 3.0, "tick_marks": true, "corner_radius": 8.0 }
  },
  "default_state": { "params": { "filter/cutoff": 2400.0 } },
  "ui": {
    "width": 540,
    "header": { "title": "ACID SUB", "subtitle": "SUB-BASS ENGINE", "meter": "peak" },
    "body": {
      "type": "row",
      "children": [
        { "type": "knob", "param": "filter/cutoff" },
        { "type": "knob", "param": "tone/drive" },
        { "type": "button", "tool": "brighten" }
      ]
    }
  },
  "assets": {
    "ir/hall": { "mime": "audio/wav", "sha256": "...", "data_b64": "..." }
  }
}
```

The optional `source` and `source_language` fields preserve authoring metadata. Philoop always runs the compiled WebAssembly module. Existing v1 bundles containing source continue to load without recompilation. Changing the archived text alone has no effect on the sound.

When `redistributable == false`, hosts reference the locally installed plugin in project files using `CoreRef`:

```json
{
  "id": "com.vendor.commercial-synth",
  "version": "2.1.0",
  "wasm_sha256": "<sha256>",
  "frozen_stem": "Stems/lead-frozen.wav"
}
```

### 6.1 Plugin manifest

The bundle’s `manifest` and the core’s `pact_describe` use the same [Manifest](spec/src/manifest.rs). It identifies the plugin by `id`, `name` and `category` (`instrument`, `effect` or `utility`). Audio buses specify a name, channel count and optional `main` flag. Latency and tail lengths are in samples.

- **Parameters** have a unique numeric `id` for DSP events and a stable `key` for controls and automation. Supply `name`, `min`, `max` and `default` in plain units. Optional fields include `unit`, `group`, `kind` (`float`, `int`, `bool` or `enum` with `labels`), `automatable`, `modulatable` and `readonly`. The `curve` maps normalized control travel to plain values. Choose `linear` (default), `log` or `exp` with positive bounds, or `skew` with a power exponent in `skew`.
- **Telemetry** streams have an `id`, `key`, `name`, `kind` and `len` of 1 to 4096 floats. Kinds are `meter`, `curve`, `scope`, `spectrum`, `voices` and `scalar`.
- **Tools** describe named plugin operations with a unique `name`, a `description` and an optional JSON Schema in `input_schema`. A button and an agent can call the same tool through the host. A plugin can also describe its structured state in `state_schema`.

### 6.2 Faceplates and themes

The [faceplate](spec/src/ui.rs) has a required `body` node and optional `width`, `height` and `header`. A header has a title and optional subtitle, badge and meter key. Each node carries a `type`.

| Nodes | Binding |
| --- | --- |
| `row`, `column`, `grid`, `section`, `tabs` | Nest nodes in `children`. A grid can specify `columns`. Use titled sections as tab pages. |
| `knob`, `fader`, `toggle`, `select` | Set `param` to a parameter key. Knobs, faders and toggles can name a theme `skin`. |
| `xy_pad` | Bind `x_param` and `y_param` to two parameter keys. A pad can name a theme `skin`. |
| `button` | Supply a `tool` name and optional `args` object and `skin`. |
| `display` | Choose `kind` from `envelope`, `adsr`, `waveshaper`, `filter`, `meter`, `scope`, `spectrum`, `led`, `response_curve` and `voice_leds`. Bind `params` or a `telemetry` key. |
| `text`, `divider`, `spacer` | Add labels and spacing. |

For `adsr`, supply parameter keys in attack, decay, sustain, release order. Omitted trailing stages use defaults. For `envelope`, one key controls decay, two control decay and release, three control attack, decay and release, and four control all stages.

All references must resolve against the manifest. The [theme](spec/src/theme.rs) defines a palette, spacing, font scale, a default control and named `control_skins`. Colors use `#RRGGBB` or `#RRGGBBAA`. A skin keyed by `param:<key>` styles that parameter across layouts.

### 6.3 Focused controls in Philoop

Philoop accepts the faceplate as `pact_ui` when creating a plugin. To focus on a few controls of one instance, pass the same layout fields plus `id` and `title` in `plugin_view`. For example, after inspecting the instrument with `plugin_inspect`, use its track ID and the current song token.

```json
{
  "op": "plugin_view",
  "token": "T",
  "track": "acid-sub",
  "view": {
    "id": "bass-tone",
    "title": "Bass tone",
    "body": {
      "type": "row",
      "children": [
        { "type": "knob", "param": "filter/cutoff" },
        { "type": "knob", "param": "tone/drive" }
      ]
    }
  }
}
```

The focused view belongs to the song. Pass `clear: true` in place of `view` to return to the bundle’s faceplate. If the bundle omits `ui`, Philoop generates a faceplate from the manifest. All three layouts use the same renderer and theme.

For a PACT instance, `plugin_inspect` reports the generated layout as `auto_view`. The existing fields `ui_mode: "stock"` and `stock_ui: true` mean that this layout is active. Philoop can read older song views using `root` and reports them through `plugin_inspect` using `body`.

---

## 7. Building and packaging a plugin

### 7.1 Compile a WebAssembly module

Use a toolchain that can export the functions in §3 and restrict imports to the list in §2. For example, use `no_std` Rust with the `wasm32-unknown-unknown` target, or save the following stereo gain effect as `gain.c` and build it with the Clang command in the first line. This minimal example handles direct gain changes and omits sample-accurate automation.

```c
// clang --target=wasm32 -O3 -mbulk-memory -nostdlib -Wl,--no-entry -Wl,--export-dynamic gain.c -o gain.wasm
#include <stdint.h>

extern unsigned char __heap_base;
static double g_gain = 1.0;
static double g_tempo = 120.0;

static const char MANIFEST[] =
    "{\"id\":\"com.example.c-gain\",\"name\":\"C Gain\",\"version\":\"1.0.0\","
    "\"category\":\"effect\",\"audio_inputs\":[{\"name\":\"In\",\"channels\":2,\"main\":true}],"
    "\"audio_outputs\":[{\"name\":\"Out\",\"channels\":2,\"main\":true}],"
    "\"params\":[{\"id\":0,\"key\":\"gain\",\"name\":\"Gain\",\"min\":0.0,\"max\":2.0,\"default\":1.0}]}";

__attribute__((export_name("pact_abi_version"))) uint32_t pact_abi_version(void) { return 1; }
__attribute__((export_name("pact_io_base"))) uint32_t pact_io_base(void) {
    uintptr_t p = (uintptr_t)&__heap_base;
    return (uint32_t)((p + 7u) & ~7u);
}
__attribute__((export_name("pact_describe"))) int32_t pact_describe(uint8_t* out, uint32_t cap) {
    uint32_t len = sizeof(MANIFEST) - 1;
    if (cap < len) return (int32_t)len;
    for (uint32_t i = 0; i < len; ++i) out[i] = (uint8_t)MANIFEST[i];
    return (int32_t)len;
}
__attribute__((export_name("pact_init")))
int32_t pact_init(double sr, uint32_t max_frames, uint32_t in_ch, uint32_t out_ch) {
    (void)sr; (void)max_frames; (void)in_ch; (void)out_ch; return 0;
}
__attribute__((export_name("pact_reset"))) void pact_reset(void) {}
__attribute__((export_name("pact_set_param"))) void pact_set_param(uint32_t id, double val) {
    if (id == 0) g_gain = val < 0.0 ? 0.0 : (val > 2.0 ? 2.0 : val);
}
__attribute__((export_name("pact_get_param"))) double pact_get_param(uint32_t id) {
    return id == 0 ? g_gain : 0.0;
}
// Optional: the host's transport before each block (§4.2). A tempo-synced
// effect would time itself from g_tempo.
__attribute__((export_name("pact_set_transport")))
void pact_set_transport(const uint8_t* info, uint32_t len) {
    if (len < 128) return;
    uint32_t flags; double tempo;
    __builtin_memcpy(&flags, info + 0, 4);
    __builtin_memcpy(&tempo, info + 24, 8);
    g_tempo = (flags & 1u) ? tempo : 120.0;   /* HAS_TEMPO */
}
__attribute__((export_name("pact_process")))
int32_t pact_process(const float* in_buf, float* out_buf, uint32_t frames,
                     const uint8_t* ev_ptr, uint32_t ev_count) {
    (void)ev_ptr; (void)ev_count;
    float g = (float)g_gain;
    for (uint32_t i = 0; i < frames * 2; ++i) out_buf[i] = in_buf[i] * g;
    return 0;
}
```

### 7.2 Package the module with Philoop

Send one JSON object per line to `philoop-agent`. Substitute absolute paths on your system. On Windows, paths such as `C:/work/gain.wasm` work in JSON.

```json
{"op":"pact_pack","wasm_file":"/work/gain.wasm","out":"/work/gain.pact"}
```

No song is required. `pact_pack` checks the module in the PACT host, reads its manifest, and builds a `pact.bundle/1` bundle with a checksum and default theme. Optionally supply `pact_theme` and `pact_ui` (§6.2). A missing faceplate lets Philoop generate controls from the manifest. The output directory must exist and the destination must be new. Omit `out` to receive the bundle in the reply without writing a file.

To import the effect into an open song, substitute its current token and a track ID.

```json
{"op":"add_effect","track":"bass","token":"<current token>","pact_file":"/work/gain.pact"}
```

For an instrument, use `pact_file` on `add_track` with `kind: "instrument"` or on `instrument`. A prebuilt `.pact` file needs no packaging step. To change the DSP, rebuild the Wasm module and package a new file. To adjust a plugin instance, use `plugin_set` or `plugin_tool`.

Rust tools can also use `pact_spec::PluginBundle::from_wasm(manifest, &wasm)` to construct a bundle. The host checks the manifest against `pact_describe` when loading it.
