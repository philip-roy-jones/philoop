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
    "id": "org.pact.warm-sub",
    "latency_samples": 0,
    "name": "Warm Sub",
    "params": [
      {
        "automatable": true,
        "curve": "log",
        "default": 900,
        "group": "Filter",
        "id": 1,
        "key": "filter/cutoff",
        "kind": "float",
        "max": 18000,
        "min": 40,
        "modulatable": true,
        "name": "Cutoff",
        "readonly": false,
        "unit": "Hz"
      },
      {
        "automatable": true,
        "curve": "linear",
        "default": 0.25,
        "group": "Filter",
        "id": 2,
        "key": "filter/res",
        "kind": "float",
        "max": 0.9,
        "min": 0,
        "modulatable": true,
        "name": "Res",
        "readonly": false,
        "unit": "%"
      },
      {
        "automatable": true,
        "curve": "linear",
        "default": 2,
        "group": "Tone",
        "id": 3,
        "key": "tone/drive",
        "kind": "float",
        "max": 24,
        "min": 0,
        "modulatable": true,
        "name": "Drive",
        "readonly": false,
        "unit": "dB"
      },
      {
        "automatable": true,
        "curve": "log",
        "default": 180,
        "group": "Env",
        "id": 4,
        "key": "env/release",
        "kind": "float",
        "max": 2000,
        "min": 5,
        "modulatable": true,
        "name": "Release",
        "readonly": false,
        "unit": "ms"
      }
    ],
    "tail_samples": 4800,
    "telemetry": [
      {
        "id": 0,
        "key": "peak",
        "kind": "meter",
        "len": 2,
        "name": "Peak"
      }
    ],
    "tools": [],
    "vendor": "PACT",
    "version": "0.1.0",
    "voices": 8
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
    "id": "org.pact.warm-sub.theme",
    "name": "Warm Sub",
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
  "wasm_b64": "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cHJlc3Npb24iOmZhbHNlLCJzdHJ1Y3R1cmVkX3N0YXRlIjp0cnVlLCJjdXN0b21fdG9vbHMiOmZhbHNlLCJ0cmFuc3BvcnQiOnRydWUsInNpZGVjaGFpbiI6ZmFsc2V9LCJwYXJhbXMiOlt7ImlkIjoxLCJrZXkiOiJmaWx0ZXIvY3V0b2ZmIiwibmFtZSI6IkN1dG9mZiIsImdyb3VwIjoiRmlsdGVyIiwidW5pdCI6Ikh6Iiwia2luZCI6ImZsb2F0IiwibWluIjo0MC4wLCJtYXgiOjE4MDAwLjAsImRlZmF1bHQiOjkwMC4wLCJjdXJ2ZSI6ImxvZyIsImF1dG9tYXRhYmxlIjp0cnVlLCJtb2R1bGF0YWJsZSI6dHJ1ZSwicmVhZG9ubHkiOmZhbHNlfSx7ImlkIjoyLCJrZXkiOiJmaWx0ZXIvcmVzIiwibmFtZSI6IlJlcyIsImdyb3VwIjoiRmlsdGVyIiwidW5pdCI6IiUiLCJraW5kIjoiZmxvYXQiLCJtaW4iOjAuMCwibWF4IjowLjksImRlZmF1bHQiOjAuMjUsImN1cnZlIjoibGluZWFyIiwiYXV0b21hdGFibGUiOnRydWUsIm1vZHVsYXRhYmxlIjp0cnVlLCJyZWFkb25seSI6ZmFsc2V9LHsiaWQiOjMsImtleSI6InRvbmUvZHJpdmUiLCJuYW1lIjoiRHJpdmUiLCJncm91cCI6IlRvbmUiLCJ1bml0IjoiZEIiLCJraW5kIjoiZmxvYXQiLCJtaW4iOjAuMCwibWF4IjoyNC4wLCJkZWZhdWx0IjoyLjAsImN1cnZlIjoibGluZWFyIiwiYXV0b21hdGFibGUiOnRydWUsIm1vZHVsYXRhYmxlIjp0cnVlLCJyZWFkb25seSI6ZmFsc2V9LHsiaWQiOjQsImtleSI6ImVudi9yZWxlYXNlIiwibmFtZSI6IlJlbGVhc2UiLCJncm91cCI6IkVudiIsInVuaXQiOiJtcyIsImtpbmQiOiJmbG9hdCIsIm1pbiI6NS4wLCJtYXgiOjIwMDAuMCwiZGVmYXVsdCI6MTgwLjAsImN1cnZlIjoibG9nIiwiYXV0b21hdGFibGUiOnRydWUsIm1vZHVsYXRhYmxlIjp0cnVlLCJyZWFkb25seSI6ZmFsc2V9XSwidGVsZW1ldHJ5IjpbeyJpZCI6MCwia2V5IjoicGVhayIsIm5hbWUiOiJQZWFrIiwia2luZCI6Im1ldGVyIiwibGVuIjoyfV0sInRvb2xzIjpbXX0=",
  "wasm_sha256": "8ef2f9e3b35959f5b823eaf6625b58020f0207d9d0adaead5022c7658bb73ce8"
}
