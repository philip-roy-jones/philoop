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
    "id": "org.test.gain",
    "latency_samples": 0,
    "name": "Gain",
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
    "id": "org.test.gain.theme",
    "name": "Gain",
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
  "wasm_b64": "AGFzbQEAAAABOgpgAn19An19YAABf2ACf38Bf2AAAGAEfH9/fwF/YAJ/fABgAX8BfGACf38AYAF/AX9gBX9/f39/AX8DDQwAAQECAwQFBgcJCAcFAwEAAQfIAQwGbWVtb3J5AgAQcGFjdF9hYmlfdmVyc2lvbgABDHBhY3RfaW9fYmFzZQACDXBhY3RfZGVzY3JpYmUAAwpwYWN0X3Jlc2V0AAQJcGFjdF9pbml0AAUOcGFjdF9zZXRfcGFyYW0ABg5wYWN0X2dldF9wYXJhbQAHEnBhY3Rfc2V0X3RyYW5zcG9ydAAIDHBhY3RfcHJvY2VzcwAJFHBhY3Rfc2V0X3JlbmRlcl9tb2RlAAoTcGFjdF9zZXRfdHJhY2tfaW5mbwALCpQJDBYAIABBgAIrAwC2lCABQYACKwMAtpQLBABBAQsFAEGgBwsaACABQfQETwRAIABBkAJB9AT8CgAAC0H0BAseAEEcQfis0ZEBNgIAQSxDAAAAADgCAEEwQQA2AgALdABBACAAOQMAQQggALY4AgBBDEMAAIA/IAC2lTgCAEEQIAE2AgBBFCACNgIAQRggAzYCAEEkQwAA8EI4AgBBOEMAAIBAOAIAQTxDAACAQDgCAEHoAEQAAAAAAAAQQDkDAEGAAkQAAAAAAADgPzkDABAEQQALJwAgAEEBRgRAQYACIAFEAAAAAAAAAAClRAAAAAAAAPA/pDkDAA8LCxoAIABBAUYEQEGAAisDAA8LRAAAAAAAAAAAC5AEBQF/AX4BfAF8A38gAUGAAUkEQA8LIAAoAgAhAkE0IAI2AgBBmAEgAkEJdkEBcTYCAEHAACAAKQMQNwMAIAJBAXEEQCAAKwMYIQUFRAAAAAAAAF5AIQULQSQgBbY4AgAgAkECcQRAIAJBAXEEQEHIACAAKQM4NwMAQdAAIAArA0A5AwBB2AAgBUQAAAAAAABOQEEAKwMAoqM5AwAFQcgAIAApAxA3AwBB0AAgACsDIDkDAEHYAEQAAAAAAAAAADkDAAsFQcgAIAApAxA3AwBB0ABEAAAAAAAAAAA5AwBB2ABEAAAAAAAAAAA5AwALIAAoAgQhByAAKAIIIQggAkEIcUEARyAHQQBHcSAIQQBHcQRAQTggB7M4AgBBPCAIszgCAEHoACAHuEQAAAAAAAAQQKIgCLijOQMABUE4QwAAgEA4AgBBPEMAAIBAOAIAQegARAAAAAAAABBAOQMACyACQRBxBEBB4AAgACsDKDkDAEHwACAAKAIMNgIABUHgAEQAAAAAAAAAADkDAEHwAEEANgIACyACQQRxBEBBgAEgACsDMCAAKQMQuUEAKwMAo6E5AwAFQYABRAAAAAAAAAAAOQMACyACQYIBcUGCAUYEQEGQASAAKwNYtjgCAEGUASAAKwNgtjgCAAVBkAFDAAAAADgCAEGUAUMAAAAAOAIAC0EAIQZBwAApAwAgBq18IQMLpwEDBH8CfQh/AkADQCAFIAJPDQECQANAIAYgBE8NASADIAZBGGxqIgcoAgAgBUsNASAHKAIEIQggCEEERgRAIAcoAgggBysDEBAGCyAGQQFqIQYMAAsLIAAgBUEEbGoqAgAhCSAAIAIgBWpBBGxqKgIAIQogCSAKEAAhCiEJIAEgBUEEbGogCTgCACABIAIgBWpBBGxqIAo4AgAgBUEBaiEFDAALC0EACxcAIABBAUsEQEF/DwtBmAEgADYCAEEAC6oBAQF/IAFBmAJJBEAPCyAAKAIAIQJBnAEgAjYCAEG0AUEBNgIAQaABIAAoAgQ2AgAgAkECcQRAQaQBIAAtAAyzQwAAf0OVOAIAQagBIAAtAA2zQwAAf0OVOAIAQawBIAAtAA6zQwAAf0OVOAIABUGkAUMAAAAAOAIAQagBQwAAAAA4AgBBrAFDAAAAADgCAAtBsAEgAkEEcQR9IAAoAhCzBUMAAAAACzgCAAsL/AQBAEGQAgv0BHsiaWQiOiJvcmcudGVzdC5nYWluIiwibmFtZSI6IkdhaW4iLCJ2ZW5kb3IiOiJQQUNUIiwidmVyc2lvbiI6IjAuMS4wIiwiY2F0ZWdvcnkiOiJlZmZlY3QiLCJkZXNjcmlwdGlvbiI6IiIsImF1ZGlvX2lucHV0cyI6W3sibmFtZSI6Ik1haW4iLCJjaGFubmVscyI6MiwibWFpbiI6dHJ1ZX1dLCJhdWRpb19vdXRwdXRzIjpbeyJuYW1lIjoiTWFpbiIsImNoYW5uZWxzIjoyLCJtYWluIjp0cnVlfV0sImxhdGVuY3lfc2FtcGxlcyI6MCwidGFpbF9zYW1wbGVzIjowLCJ2b2ljZXMiOjAsImNhcGFiaWxpdGllcyI6eyJub3RlX2lucHV0IjpmYWxzZSwicG9seV9leHByZXNzaW9uIjpmYWxzZSwic3RydWN0dXJlZF9zdGF0ZSI6dHJ1ZSwiY3VzdG9tX3Rvb2xzIjpmYWxzZSwidHJhbnNwb3J0Ijp0cnVlLCJzaWRlY2hhaW4iOmZhbHNlfSwicGFyYW1zIjpbeyJpZCI6MSwia2V5IjoiZ2FpbiIsIm5hbWUiOiJHYWluIiwiZ3JvdXAiOiIiLCJ1bml0IjoiJSIsImtpbmQiOiJmbG9hdCIsIm1pbiI6MC4wLCJtYXgiOjEuMCwiZGVmYXVsdCI6MC41LCJjdXJ2ZSI6ImxpbmVhciIsImF1dG9tYXRhYmxlIjp0cnVlLCJtb2R1bGF0YWJsZSI6dHJ1ZSwicmVhZG9ubHkiOmZhbHNlfV0sInRlbGVtZXRyeSI6W10sInRvb2xzIjpbXX0=",
  "wasm_sha256": "bfac66b6b94a80d9ff0a6079dbf8ddb9559a54af2757cc39a439b0fb8fda6f20"
}
