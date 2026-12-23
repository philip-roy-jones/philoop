{
  "format": "pact.bundle/1",
  "manifest": {
    "audio_inputs": [
      {
        "channels": 2,
        "main": true,
        "name": "Main"
      }
    ],
    "audio_outputs": [
      {
        "channels": 2,
        "main": true,
        "name": "Main"
      }
    ],
    "capabilities": {
      "custom_tools": false,
      "note_input": false,
      "poly_expression": false,
      "sidechain": false,
      "structured_state": true,
      "transport": true
    },
    "category": "effect",
    "description": "",
    "id": "org.philoop.test.level",
    "latency_samples": 0,
    "name": "Level",
    "params": [
      {
        "automatable": true,
        "curve": "linear",
        "default": 0.25,
        "group": "",
        "id": 1,
        "key": "tone",
        "kind": "float",
        "max": 1,
        "min": 0,
        "modulatable": true,
        "name": "Tone",
        "readonly": false,
        "unit": "%"
      },
      {
        "automatable": true,
        "curve": "linear",
        "default": 0,
        "group": "",
        "id": 2,
        "key": "bright",
        "kind": "bool",
        "max": 1,
        "min": 0,
        "modulatable": false,
        "name": "Bright",
        "readonly": false,
        "unit": ""
      },
      {
        "automatable": true,
        "curve": "linear",
        "default": 0,
        "group": "",
        "id": 3,
        "key": "mode",
        "kind": "enum",
        "labels": [
          "Low",
          "High"
        ],
        "max": 1,
        "min": 0,
        "modulatable": false,
        "name": "Mode",
        "readonly": false,
        "unit": ""
      },
      {
        "automatable": true,
        "curve": "linear",
        "default": 0.75,
        "group": "",
        "id": 4,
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
    "voices": 0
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
    "id": "org.philoop.test.level.theme",
    "name": "Level",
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
  "wasm_b64": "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ZXZlbCIsInZlbmRvciI6IlBBQ1QiLCJ2ZXJzaW9uIjoiMC4xLjAiLCJjYXRlZ29yeSI6ImVmZmVjdCIsImRlc2NyaXB0aW9uIjoiIiwiYXVkaW9faW5wdXRzIjpbeyJuYW1lIjoiTWFpbiIsImNoYW5uZWxzIjoyLCJtYWluIjp0cnVlfV0sImF1ZGlvX291dHB1dHMiOlt7Im5hbWUiOiJNYWluIiwiY2hhbm5lbHMiOjIsIm1haW4iOnRydWV9XSwibGF0ZW5jeV9zYW1wbGVzIjowLCJ0YWlsX3NhbXBsZXMiOjAsInZvaWNlcyI6MCwiY2FwYWJpbGl0aWVzIjp7Im5vdGVfaW5wdXQiOmZhbHNlLCJwb2x5X2V4cHJlc3Npb24iOmZhbHNlLCJzdHJ1Y3R1cmVkX3N0YXRlIjp0cnVlLCJjdXN0b21fdG9vbHMiOmZhbHNlLCJ0cmFuc3BvcnQiOnRydWUsInNpZGVjaGFpbiI6ZmFsc2V9LCJwYXJhbXMiOlt7ImlkIjoxLCJrZXkiOiJ0b25lIiwibmFtZSI6IlRvbmUiLCJncm91cCI6IiIsInVuaXQiOiIlIiwia2luZCI6ImZsb2F0IiwibWluIjowLjAsIm1heCI6MS4wLCJkZWZhdWx0IjowLjI1LCJjdXJ2ZSI6ImxpbmVhciIsImF1dG9tYXRhYmxlIjp0cnVlLCJtb2R1bGF0YWJsZSI6dHJ1ZSwicmVhZG9ubHkiOmZhbHNlfSx7ImlkIjoyLCJrZXkiOiJicmlnaHQiLCJuYW1lIjoiQnJpZ2h0IiwiZ3JvdXAiOiIiLCJ1bml0IjoiIiwia2luZCI6ImJvb2wiLCJtaW4iOjAuMCwibWF4IjoxLjAsImRlZmF1bHQiOjAuMCwiY3VydmUiOiJsaW5lYXIiLCJhdXRvbWF0YWJsZSI6dHJ1ZSwibW9kdWxhdGFibGUiOmZhbHNlLCJyZWFkb25seSI6ZmFsc2V9LHsiaWQiOjMsImtleSI6Im1vZGUiLCJuYW1lIjoiTW9kZSIsImdyb3VwIjoiIiwidW5pdCI6IiIsImtpbmQiOiJlbnVtIiwibWluIjowLjAsIm1heCI6MS4wLCJkZWZhdWx0IjowLjAsImN1cnZlIjoibGluZWFyIiwibGFiZWxzIjpbIkxvdyIsIkhpZ2giXSwiYXV0b21hdGFibGUiOnRydWUsIm1vZHVsYXRhYmxlIjpmYWxzZSwicmVhZG9ubHkiOmZhbHNlfSx7ImlkIjo0LCJrZXkiOiJnYWluIiwibmFtZSI6IkdhaW4iLCJncm91cCI6IiIsInVuaXQiOiIlIiwia2luZCI6ImZsb2F0IiwibWluIjowLjAsIm1heCI6MS4wLCJkZWZhdWx0IjowLjc1LCJjdXJ2ZSI6ImxpbmVhciIsImF1dG9tYXRhYmxlIjp0cnVlLCJtb2R1bGF0YWJsZSI6dHJ1ZSwicmVhZG9ubHkiOmZhbHNlfV0sInRlbGVtZXRyeSI6W10sInRvb2xzIjpbXX0=",
  "wasm_sha256": "9df1f2728859720d59fa9e45d81661319319ef9260752f8e6fe07d761a33b0f7"
}
