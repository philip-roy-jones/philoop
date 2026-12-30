use eframe::egui::Color32;
use philoop_engine::pact::spec::{ControlSkin, ThemeSpec};

/// Parse `#RRGGBB` or `#RRGGBBAA` into an `egui::Color32`.
fn parse_hex_color(hex: &str) -> Option<Color32> {
    let s = hex.strip_prefix('#').unwrap_or(hex);
    if !matches!(s.len(), 6 | 8) || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(s, 16).ok()?;
    let rgba = if s.len() == 6 {
        (value << 8) | 0xff
    } else {
        value
    };
    let [r, g, b, a] = rgba.to_be_bytes();
    Some(Color32::from_rgba_unmultiplied(r, g, b, a))
}

/// Pre-parsed color palette and layout metrics for a PACT plugin.
#[derive(Debug, Clone)]
pub struct ResolvedTheme {
    pub spec: ThemeSpec,
    pub background: Color32,
    pub background_top: Option<Color32>,
    pub panel: Color32,
    pub screen: Color32,
    pub border: Color32,
    pub accent: Color32,
    pub accent_secondary: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub meter_low: Color32,
    pub meter_mid: Color32,
    pub meter_high: Color32,
    pub glow: bool,
    pub spacing: f32,
    pub font_scale: f32,
}

impl Default for ResolvedTheme {
    fn default() -> Self {
        Self::from_spec(ThemeSpec::default())
    }
}

impl ResolvedTheme {
    pub fn from_spec(spec: ThemeSpec) -> Self {
        let p = &spec.palette;
        Self {
            background: parse_hex_color(&p.background)
                .unwrap_or(Color32::from_rgb(0x1c, 0x1d, 0x21)),
            background_top: p.background_top.as_deref().and_then(parse_hex_color),
            panel: parse_hex_color(&p.panel).unwrap_or(Color32::from_rgb(0x25, 0x27, 0x2d)),
            screen: parse_hex_color(&p.screen).unwrap_or(Color32::from_rgb(0x08, 0x0a, 0x0f)),
            border: parse_hex_color(&p.border).unwrap_or(Color32::from_rgb(0x38, 0x3b, 0x44)),
            accent: parse_hex_color(&p.accent).unwrap_or(Color32::from_rgb(0xf3, 0x9c, 0x3d)),
            accent_secondary: parse_hex_color(&p.accent_secondary)
                .unwrap_or(Color32::from_rgb(0x5e, 0xc4, 0x7a)),
            text: parse_hex_color(&p.text).unwrap_or(Color32::from_rgb(0xec, 0xee, 0xf2)),
            muted: parse_hex_color(&p.muted).unwrap_or(Color32::from_rgb(0x8f, 0x94, 0xa3)),
            meter_low: parse_hex_color(&p.meter_low).unwrap_or(Color32::from_rgb(0x4e, 0xc2, 0x6b)),
            meter_mid: parse_hex_color(&p.meter_mid).unwrap_or(Color32::from_rgb(0xe5, 0xb8, 0x3b)),
            meter_high: parse_hex_color(&p.meter_high)
                .unwrap_or(Color32::from_rgb(0xe2, 0x50, 0x50)),
            glow: p.glow,
            spacing: spec.spacing.clamp(2.0, 24.0),
            font_scale: spec.font_scale.clamp(0.7, 2.0),
            spec,
        }
    }

    pub fn resolve_color(&self, hex: Option<&str>, fallback: Color32) -> Color32 {
        hex.and_then(parse_hex_color).unwrap_or(fallback)
    }

    pub fn control_accent(&self, skin: &ControlSkin, color: Option<&str>) -> Color32 {
        self.resolve_color(color.or(skin.accent_override.as_deref()), self.accent)
    }

    pub fn meter_color(&self, level: f32) -> Color32 {
        if level > 0.9 {
            self.meter_high
        } else if level > 0.65 {
            self.meter_mid
        } else {
            self.meter_low
        }
    }
}

pub fn blend(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| {
        (x as f32 + (y as f32 - x as f32) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color32::from_rgba_premultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rgb_and_rgba_and_rejects_non_ascii_hex() {
        assert_eq!(
            parse_hex_color("#ff8011"),
            Some(Color32::from_rgb(255, 128, 17))
        );
        assert_eq!(
            parse_hex_color("4ec26b80"),
            Some(Color32::from_rgba_unmultiplied(78, 194, 107, 128))
        );
        assert_eq!(parse_hex_color("#a☀00"), None);
        assert_eq!(parse_hex_color("#+a00ff"), None);
    }
}
