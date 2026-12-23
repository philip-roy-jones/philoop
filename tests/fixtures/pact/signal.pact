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
    "id": "org.philoop.test.signal",
    "latency_samples": 0,
    "name": "Signal",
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
    "id": "org.philoop.test.signal.theme",
    "name": "Signal",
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
  "wasm_b64": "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dCI6dHJ1ZSwicG9seV9leHByZXNzaW9uIjpmYWxzZSwic3RydWN0dXJlZF9zdGF0ZSI6dHJ1ZSwiY3VzdG9tX3Rvb2xzIjpmYWxzZSwidHJhbnNwb3J0Ijp0cnVlLCJzaWRlY2hhaW4iOmZhbHNlfSwicGFyYW1zIjpbeyJpZCI6MSwia2V5IjoidG9uZSIsIm5hbWUiOiJUb25lIiwiZ3JvdXAiOiIiLCJ1bml0IjoiJSIsImtpbmQiOiJmbG9hdCIsIm1pbiI6MC4wLCJtYXgiOjEuMCwiZGVmYXVsdCI6MC4yNSwiY3VydmUiOiJsaW5lYXIiLCJhdXRvbWF0YWJsZSI6dHJ1ZSwibW9kdWxhdGFibGUiOnRydWUsInJlYWRvbmx5IjpmYWxzZX0seyJpZCI6Miwia2V5IjoiYnJpZ2h0IiwibmFtZSI6IkJyaWdodCIsImdyb3VwIjoiIiwidW5pdCI6IiIsImtpbmQiOiJib29sIiwibWluIjowLjAsIm1heCI6MS4wLCJkZWZhdWx0IjowLjAsImN1cnZlIjoibGluZWFyIiwiYXV0b21hdGFibGUiOnRydWUsIm1vZHVsYXRhYmxlIjpmYWxzZSwicmVhZG9ubHkiOmZhbHNlfSx7ImlkIjozLCJrZXkiOiJtb2RlIiwibmFtZSI6Ik1vZGUiLCJncm91cCI6IiIsInVuaXQiOiIiLCJraW5kIjoiZW51bSIsIm1pbiI6MC4wLCJtYXgiOjEuMCwiZGVmYXVsdCI6MC4wLCJjdXJ2ZSI6ImxpbmVhciIsImxhYmVscyI6WyJMb3ciLCJIaWdoIl0sImF1dG9tYXRhYmxlIjp0cnVlLCJtb2R1bGF0YWJsZSI6ZmFsc2UsInJlYWRvbmx5IjpmYWxzZX0seyJpZCI6NCwia2V5IjoiZ2FpbiIsIm5hbWUiOiJHYWluIiwiZ3JvdXAiOiIiLCJ1bml0IjoiJSIsImtpbmQiOiJmbG9hdCIsIm1pbiI6MC4wLCJtYXgiOjEuMCwiZGVmYXVsdCI6MC43NSwiY3VydmUiOiJsaW5lYXIiLCJhdXRvbWF0YWJsZSI6dHJ1ZSwibW9kdWxhdGFibGUiOnRydWUsInJlYWRvbmx5IjpmYWxzZX1dLCJ0ZWxlbWV0cnkiOltdLCJ0b29scyI6W119",
  "wasm_sha256": "2bd521dc47390c2cbab9e888224c332984ac28baf645e85787eeb96b6cdc7a36"
}
