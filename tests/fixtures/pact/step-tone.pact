{
  "format": "pact.bundle/1",
  "manifest": {
    "audio_inputs": [],
    "audio_outputs": [
      {
        "channels": 2,
        "main": true,
        "name": "Main"
      }
    ],
    "capabilities": {
      "custom_tools": false,
      "note_input": true,
      "poly_expression": false,
      "sidechain": false,
      "structured_state": true,
      "transport": true
    },
    "category": "instrument",
    "description": "",
    "id": "org.philoop.test.tempo-tone",
    "latency_samples": 0,
    "name": "Tempo Tone",
    "params": [
      {
        "automatable": true,
        "curve": "linear",
        "default": 0.5,
        "group": "",
        "id": 1,
        "key": "gain",
        "kind": "float",
        "max": 1,
        "min": 0,
        "modulatable": true,
        "name": "Gain",
        "readonly": false,
        "unit": "%"
      }
    ],
    "tail_samples": 0,
    "telemetry": [],
    "tools": [],
    "vendor": "PACT",
    "version": "0.1.0",
    "voices": 2
  },
  "redistributable": true,
  "theme": {
    "default_control": {
      "arc_width": 3,
      "cap": "flat",
      "corner_radius": 4,
      "sweep_degrees": 270,
      "tick_marks": false
    },
    "font_scale": 1,
    "id": "org.philoop.test.tempo-tone.theme",
    "name": "Tempo Tone",
    "palette": {
      "accent": "#f39c3d",
      "accent_secondary": "#5ec47a",
      "background": "#1c1d21",
      "border": "#383b44",
      "glow": false,
      "meter_high": "#e25050",
      "meter_low": "#4ec26b",
      "meter_mid": "#e5b83b",
      "muted": "#8f94a3",
      "panel": "#25272d",
      "screen": "#080a0f",
      "text": "#eceef2",
      "warn": "#e25d5d"
    },
    "spacing": 8
  },
  "wasm_b64": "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",
  "wasm_sha256": "ac33bb5ab34546fa18ec4816ea7fe8b7d9817ed5f0fac349b93672d4f6fb4885"
}
