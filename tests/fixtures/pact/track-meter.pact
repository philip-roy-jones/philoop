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
    "id": "org.philoop.test.track-meter",
    "latency_samples": 0,
    "name": "Track Meter",
    "params": [],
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
    "id": "org.philoop.test.track-meter.theme",
    "name": "Track Meter",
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
  "wasm_b64": "AGFzbQEAAAABOgpgAn19An19YAAAYAABf2ACf38Bf2AEfH9/fwF/YAJ/fABgAX8BfGACf38AYAF/AX9gBX9/f39/AX8DDg0AAQICAwEEBQYHCQgHBQMBAAEHyAEMBm1lbW9yeQIAEHBhY3RfYWJpX3ZlcnNpb24AAgxwYWN0X2lvX2Jhc2UAAw1wYWN0X2Rlc2NyaWJlAAQKcGFjdF9yZXNldAAFCXBhY3RfaW5pdAAGDnBhY3Rfc2V0X3BhcmFtAAcOcGFjdF9nZXRfcGFyYW0ACBJwYWN0X3NldF90cmFuc3BvcnQACQxwYWN0X3Byb2Nlc3MAChRwYWN0X3NldF9yZW5kZXJfbW9kZQALE3BhY3Rfc2V0X3RyYWNrX2luZm8ADAqDCg2QAQEBfUGgASgCAEEBRrNDAACAPZRBoAEoAgBBAkazQwAAAD2UkkGgASgCAEEDRrNDAACAPpSSQaABKAIAQQRGs0MAAAA/lJJBoAEoAgBBBUazQwAAAD6UkiECQaQBKgIAQYACKgIAQ28SgzqUkiACQZwBKAIAQQJxQQBHs0NvEgM7lJJBsAEqAgBDF7fROJSSCxQAQYACQYACKgIAQwAAgD+SOAIACwQAQQELBQBBgAYLGgAgAUHYA08EQCAAQZACQdgD/AoAAAtB2AMLPgBBgAJBAEEI/AsAQRxB+KzRkQE2AgBBLEMAAAAAOAIAQTBBADYCAEGAAkMAAAAAOAIAQbQBKAIABEAQAQsLZQBBACAAOQMAQQggALY4AgBBDEMAAIA/IAC2lTgCAEEQIAE2AgBBFCACNgIAQRggAzYCAEEkQwAA8EI4AgBBOEMAAIBAOAIAQTxDAACAQDgCAEHoAEQAAAAAAAAQQDkDABAFQQALAgALCwBEAAAAAAAAAAALkAQFAX8BfgF8AXwDfyABQYABSQRADwsgACgCACECQTQgAjYCAEGYASACQQl2QQFxNgIAQcAAIAApAxA3AwAgAkEBcQRAIAArAxghBQVEAAAAAAAAXkAhBQtBJCAFtjgCACACQQJxBEAgAkEBcQRAQcgAIAApAzg3AwBB0AAgACsDQDkDAEHYACAFRAAAAAAAAE5AQQArAwCiozkDAAVByAAgACkDEDcDAEHQACAAKwMgOQMAQdgARAAAAAAAAAAAOQMACwVByAAgACkDEDcDAEHQAEQAAAAAAAAAADkDAEHYAEQAAAAAAAAAADkDAAsgACgCBCEHIAAoAgghCCACQQhxQQBHIAdBAEdxIAhBAEdxBEBBOCAHszgCAEE8IAizOAIAQegAIAe4RAAAAAAAABBAoiAIuKM5AwAFQThDAACAQDgCAEE8QwAAgEA4AgBB6ABEAAAAAAAAEEA5AwALIAJBEHEEQEHgACAAKwMoOQMAQfAAIAAoAgw2AgAFQeAARAAAAAAAAAAAOQMAQfAAQQA2AgALIAJBBHEEQEGAASAAKwMwIAApAxC5QQArAwCjoTkDAAVBgAFEAAAAAAAAAAA5AwALIAJBggFxQYIBRgRAQZABIAArA1i2OAIAQZQBIAArA2C2OAIABUGQAUMAAAAAOAIAQZQBQwAAAAA4AgALQQAhBkHAACkDACAGrXwhAwunAQMEfwJ9CH8CQANAIAUgAk8NAQJAA0AgBiAETw0BIAMgBkEYbGoiBygCACAFSw0BIAcoAgQhCCAIQQRGBEAgBygCCCAHKwMQEAcLIAZBAWohBgwACwsgACAFQQRsaioCACEJIAAgAiAFakEEbGoqAgAhCiAJIAoQACEKIQkgASAFQQRsaiAJOAIAIAEgAiAFakEEbGogCjgCACAFQQFqIQUMAAsLQQALFwAgAEEBSwRAQX8PC0GYASAANgIAQQALrAEBAX8gAUGYAkkEQA8LIAAoAgAhAkGcASACNgIAQbQBQQE2AgBBoAEgACgCBDYCACACQQJxBEBBpAEgAC0ADLNDAAB/Q5U4AgBBqAEgAC0ADbNDAAB/Q5U4AgBBrAEgAC0ADrNDAAB/Q5U4AgAFQaQBQwAAAAA4AgBBqAFDAAAAADgCAEGsAUMAAAAAOAIAC0GwASACQQRxBH0gACgCELMFQwAAAAALOAIAEAELC+ADAQBBkAIL2AN7ImlkIjoib3JnLnBoaWxvb3AudGVzdC50cmFjay1tZXRlciIsIm5hbWUiOiJUcmFjayBNZXRlciIsInZlbmRvciI6IlBBQ1QiLCJ2ZXJzaW9uIjoiMC4xLjAiLCJjYXRlZ29yeSI6ImVmZmVjdCIsImRlc2NyaXB0aW9uIjoiIiwiYXVkaW9faW5wdXRzIjpbeyJuYW1lIjoiTWFpbiIsImNoYW5uZWxzIjoyLCJtYWluIjp0cnVlfV0sImF1ZGlvX291dHB1dHMiOlt7Im5hbWUiOiJNYWluIiwiY2hhbm5lbHMiOjIsIm1haW4iOnRydWV9XSwibGF0ZW5jeV9zYW1wbGVzIjowLCJ0YWlsX3NhbXBsZXMiOjAsInZvaWNlcyI6MCwiY2FwYWJpbGl0aWVzIjp7Im5vdGVfaW5wdXQiOmZhbHNlLCJwb2x5X2V4cHJlc3Npb24iOmZhbHNlLCJzdHJ1Y3R1cmVkX3N0YXRlIjp0cnVlLCJjdXN0b21fdG9vbHMiOmZhbHNlLCJ0cmFuc3BvcnQiOnRydWUsInNpZGVjaGFpbiI6ZmFsc2V9LCJwYXJhbXMiOltdLCJ0ZWxlbWV0cnkiOltdLCJ0b29scyI6W119",
  "wasm_sha256": "3526aee5722d34c10b7f9fb2c182f22ca773dbfd46b7aff497f7cea4115cefae"
}
