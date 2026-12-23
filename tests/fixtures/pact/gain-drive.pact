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
    "id": "org.pact.test.gain-drive",
    "latency_samples": 0,
    "name": "Gain Drive",
    "params": [
      {
        "automatable": true,
        "curve": "linear",
        "default": 6,
        "group": "Drive",
        "id": 1,
        "key": "drive/boost",
        "kind": "float",
        "max": 24,
        "min": -12,
        "modulatable": true,
        "name": "Boost",
        "readonly": false,
        "unit": "dB"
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
    "id": "org.pact.test.gain-drive.theme",
    "name": "Gain Drive",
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
  "wasm_b64": "AGFzbQEAAAABPwtgAX0BfWACfX0CfX1gAAF/YAJ/fwF/YAAAYAR8f39/AX9gAn98AGABfwF8YAJ/fwBgAX8Bf2AFf39/f38BfwIrAglwYWN0X21hdGgIZXhwMl9mMzIAAAlwYWN0X21hdGgIdGFuaF9mMzIAAAMNDAECAgMEBQYHCAoJCAUDAQABB8gBDAZtZW1vcnkCABBwYWN0X2FiaV92ZXJzaW9uAAMMcGFjdF9pb19iYXNlAAQNcGFjdF9kZXNjcmliZQAFCnBhY3RfcmVzZXQABglwYWN0X2luaXQABw5wYWN0X3NldF9wYXJhbQAIDnBhY3RfZ2V0X3BhcmFtAAkScGFjdF9zZXRfdHJhbnNwb3J0AAoMcGFjdF9wcm9jZXNzAAsUcGFjdF9zZXRfcmVuZGVyX21vZGUADBNwYWN0X3NldF90cmFja19pbmZvAA0KoQkMIwEBfUGAAisDALZDLRUqPpQQACECIAAgApQQASABIAKUEAELBABBAQsFAEHABwsaACABQZYFTwRAIABBkAJBlgX8CgAAC0GWBQseAEEcQfis0ZEBNgIAQSxDAAAAADgCAEEwQQA2AgALdABBACAAOQMAQQggALY4AgBBDEMAAIA/IAC2lTgCAEEQIAE2AgBBFCACNgIAQRggAzYCAEEkQwAA8EI4AgBBOEMAAIBAOAIAQTxDAACAQDgCAEHoAEQAAAAAAAAQQDkDAEGAAkQAAAAAAAAYQDkDABAGQQALJwAgAEEBRgRAQYACIAFEAAAAAAAAKMClRAAAAAAAADhApDkDAA8LCxoAIABBAUYEQEGAAisDAA8LRAAAAAAAAAAAC5AEBQF/AX4BfAF8A38gAUGAAUkEQA8LIAAoAgAhAkE0IAI2AgBBmAEgAkEJdkEBcTYCAEHAACAAKQMQNwMAIAJBAXEEQCAAKwMYIQUFRAAAAAAAAF5AIQULQSQgBbY4AgAgAkECcQRAIAJBAXEEQEHIACAAKQM4NwMAQdAAIAArA0A5AwBB2AAgBUQAAAAAAABOQEEAKwMAoqM5AwAFQcgAIAApAxA3AwBB0AAgACsDIDkDAEHYAEQAAAAAAAAAADkDAAsFQcgAIAApAxA3AwBB0ABEAAAAAAAAAAA5AwBB2ABEAAAAAAAAAAA5AwALIAAoAgQhByAAKAIIIQggAkEIcUEARyAHQQBHcSAIQQBHcQRAQTggB7M4AgBBPCAIszgCAEHoACAHuEQAAAAAAAAQQKIgCLijOQMABUE4QwAAgEA4AgBBPEMAAIBAOAIAQegARAAAAAAAABBAOQMACyACQRBxBEBB4AAgACsDKDkDAEHwACAAKAIMNgIABUHgAEQAAAAAAAAAADkDAEHwAEEANgIACyACQQRxBEBBgAEgACsDMCAAKQMQuUEAKwMAo6E5AwAFQYABRAAAAAAAAAAAOQMACyACQYIBcUGCAUYEQEGQASAAKwNYtjgCAEGUASAAKwNgtjgCAAVBkAFDAAAAADgCAEGUAUMAAAAAOAIAC0EAIQZBwAApAwAgBq18IQMLpwEDBH8CfQh/AkADQCAFIAJPDQECQANAIAYgBE8NASADIAZBGGxqIgcoAgAgBUsNASAHKAIEIQggCEEERgRAIAcoAgggBysDEBAICyAGQQFqIQYMAAsLIAAgBUEEbGoqAgAhCSAAIAIgBWpBBGxqKgIAIQogCSAKEAIhCiEJIAEgBUEEbGogCTgCACABIAIgBWpBBGxqIAo4AgAgBUEBaiEFDAALC0EACxcAIABBAUsEQEF/DwtBmAEgADYCAEEAC6oBAQF/IAFBmAJJBEAPCyAAKAIAIQJBnAEgAjYCAEG0AUEBNgIAQaABIAAoAgQ2AgAgAkECcQRAQaQBIAAtAAyzQwAAf0OVOAIAQagBIAAtAA2zQwAAf0OVOAIAQawBIAAtAA6zQwAAf0OVOAIABUGkAUMAAAAAOAIAQagBQwAAAAA4AgBBrAFDAAAAADgCAAtBsAEgAkEEcQR9IAAoAhCzBUMAAAAACzgCAAsLngUBAEGQAguWBXsiaWQiOiJvcmcucGFjdC50ZXN0LmdhaW4tZHJpdmUiLCJuYW1lIjoiR2FpbiBEcml2ZSIsInZlbmRvciI6IlBBQ1QiLCJ2ZXJzaW9uIjoiMC4xLjAiLCJjYXRlZ29yeSI6ImVmZmVjdCIsImRlc2NyaXB0aW9uIjoiIiwiYXVkaW9faW5wdXRzIjpbeyJuYW1lIjoiTWFpbiIsImNoYW5uZWxzIjoyLCJtYWluIjp0cnVlfV0sImF1ZGlvX291dHB1dHMiOlt7Im5hbWUiOiJNYWluIiwiY2hhbm5lbHMiOjIsIm1haW4iOnRydWV9XSwibGF0ZW5jeV9zYW1wbGVzIjowLCJ0YWlsX3NhbXBsZXMiOjAsInZvaWNlcyI6MCwiY2FwYWJpbGl0aWVzIjp7Im5vdGVfaW5wdXQiOmZhbHNlLCJwb2x5X2V4cHJlc3Npb24iOmZhbHNlLCJzdHJ1Y3R1cmVkX3N0YXRlIjp0cnVlLCJjdXN0b21fdG9vbHMiOmZhbHNlLCJ0cmFuc3BvcnQiOnRydWUsInNpZGVjaGFpbiI6ZmFsc2V9LCJwYXJhbXMiOlt7ImlkIjoxLCJrZXkiOiJkcml2ZS9ib29zdCIsIm5hbWUiOiJCb29zdCIsImdyb3VwIjoiRHJpdmUiLCJ1bml0IjoiZEIiLCJraW5kIjoiZmxvYXQiLCJtaW4iOi0xMi4wLCJtYXgiOjI0LjAsImRlZmF1bHQiOjYuMCwiY3VydmUiOiJsaW5lYXIiLCJhdXRvbWF0YWJsZSI6dHJ1ZSwibW9kdWxhdGFibGUiOnRydWUsInJlYWRvbmx5IjpmYWxzZX1dLCJ0ZWxlbWV0cnkiOltdLCJ0b29scyI6W119",
  "wasm_sha256": "d003c124d147f905d2463aba81597f55ad09737db0127f01a31c70b4b6866d54"
}
