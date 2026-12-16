//! Shared light plumbing for every integration that implements `light.*`:
//! [`LightCmd`] parses the HA `light.turn_on` / `turn_off` service data, and
//! [`color`] holds the colour maths (hs / rgb / xy / mireds). Each
//! integration keeps its own device-specific encoding.

use anyhow::{bail, Result};
use serde_json::{Map, Value};

/// A parsed `light.turn_on` / `light.turn_off` call (HA field names).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct LightCmd {
    /// false for `turn_off` (and `turn_on` with brightness 0).
    pub on: bool,
    /// Absolute brightness 1..=255 (steps applied to the current value).
    pub brightness: Option<u8>,
    /// The same brightness unrounded, 0.0-1.0 (exact for `brightness_pct`),
    /// for devices with a finer or different scale than 0-255.
    pub level: Option<f64>,
    /// Hue 0-360, saturation 0-100.
    pub hs: Option<(f64, f64)>,
    /// RGB at full value (from `rgb_color`, or derived from hs / xy).
    pub rgb: Option<[u8; 3]>,
    /// CIE xy exactly as given in `xy_color` (devices with native xy).
    pub xy: Option<(f64, f64)>,
    /// Which colour field was given: `rgb`, `hs` or `xy`.
    pub color_input: Option<&'static str>,
    pub kelvin: Option<u32>,
    pub effect: Option<String>,
    /// Seconds.
    pub transition: Option<f64>,
    /// `short` | `long`.
    pub flash: Option<String>,
}

/// A number, or a numeric string.
fn as_num(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.trim().parse().ok()).filter(|f: &f64| f.is_finite())
}

fn num(data: &Map<String, Value>, k: &str) -> Option<f64> {
    data.get(k).and_then(as_num)
}

fn pair(data: &Map<String, Value>, k: &str) -> Option<(f64, f64)> {
    let a = data.get(k)?.as_array()?;
    Some((as_num(a.first()?)?, as_num(a.get(1)?)?))
}

impl LightCmd {
    /// Parse `turn_on` / `turn_off` data. `current` is the light's current
    /// brightness (for `brightness_step*`).
    pub fn parse(service: &str, data: &Map<String, Value>, current: Option<u8>) -> Result<Self> {
        let mut c = LightCmd { transition: num(data, "transition").map(|t| t.max(0.0)), ..Default::default() };
        match service {
            "turn_off" => return Ok(c),
            "turn_on" => c.on = true,
            other => bail!("light.{other} is not supported"),
        }
        let cur = current.unwrap_or(255) as f64;
        let bri = num(data, "brightness")
            .or_else(|| num(data, "brightness_pct").map(|p| p * 255.0 / 100.0))
            .or_else(|| num(data, "brightness_step").map(|s| cur + s))
            .or_else(|| num(data, "brightness_step_pct").map(|s| cur + s * 255.0 / 100.0));
        if let Some(b) = bri {
            let level = num(data, "brightness").map(|b| b / 255.0).or_else(|| num(data, "brightness_pct").map(|p| p / 100.0)).unwrap_or(b / 255.0);
            let b = b.round().clamp(0.0, 255.0) as u8;
            if b == 0 {
                c.on = false;
                return Ok(c);
            }
            c.brightness = Some(b);
            c.level = Some(level.clamp(0.0, 1.0));
        }
        if let Some(rgb) = data.get("rgb_color").and_then(Value::as_array).filter(|a| a.len() >= 3) {
            let v: Vec<i64> = rgb.iter().take(3).map(|x| as_num(x).unwrap_or(0.0).round().clamp(0.0, 255.0) as i64).collect();
            let (h, s) = color::rgb_to_hs([v[0], v[1], v[2]]);
            c.hs = Some((h, s));
            c.rgb = Some([v[0] as u8, v[1] as u8, v[2] as u8]);
            c.color_input = Some("rgb");
        } else if let Some((h, s)) = pair(data, "hs_color") {
            let (h, s) = (h.rem_euclid(360.0), s.clamp(0.0, 100.0));
            c.hs = Some((h, s));
            c.rgb = Some(color::hs_to_rgb(h, s).map(|x| x as u8));
            c.color_input = Some("hs");
        } else if let Some((x, y)) = pair(data, "xy_color") {
            let rgb = color::xy_to_rgb(x, y);
            c.hs = Some(color::rgb_to_hs(rgb));
            c.rgb = Some(rgb.map(|x| x as u8));
            c.xy = Some((x, y));
            c.color_input = Some("xy");
        }
        let kelvin =
            num(data, "color_temp_kelvin").or_else(|| num(data, "kelvin")).or_else(|| num(data, "color_temp").filter(|m| *m > 0.0).map(color::mired_to_kelvin));
        if let (Some(k), None) = (kelvin, c.hs) {
            c.kelvin = Some(k.round().clamp(1000.0, 12000.0) as u32);
        }
        c.effect = data.get("effect").and_then(Value::as_str).map(str::to_owned).filter(|s| !s.is_empty());
        c.flash = data.get("flash").and_then(Value::as_str).map(str::to_owned);
        Ok(c)
    }

    /// Brightness as a percentage (1-100).
    pub fn brightness_pct(&self) -> Option<u8> {
        self.brightness.map(|b| ((b as f64) * 100.0 / 255.0).round().clamp(1.0, 100.0) as u8)
    }

    /// Only an on/off change (no brightness, color or effect).
    pub fn is_plain_on(&self) -> bool {
        self.brightness.is_none() && self.hs.is_none() && self.kelvin.is_none() && self.effect.is_none()
    }
}

/// Colour conversions. Hue is 0-360 degrees, saturation 0-100 % unless noted.
pub mod color {
    /// Kelvin → mireds (unrounded).
    pub fn kelvin_to_mired(k: f64) -> f64 {
        1e6 / k
    }

    /// Mireds → kelvin (unrounded).
    pub fn mired_to_kelvin(m: f64) -> f64 {
        1e6 / m
    }

    /// RGB (0-255, clamped) → (hue, saturation %), unrounded.
    pub fn rgb_to_hs_exact(rgb: [f64; 3]) -> (f64, f64) {
        let [r, g, b] = rgb.map(|c| c.clamp(0.0, 255.0) / 255.0);
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let d = max - min;
        let h = if d == 0.0 {
            0.0
        } else if max == r {
            60.0 * ((g - b) / d).rem_euclid(6.0)
        } else if max == g {
            60.0 * ((b - r) / d + 2.0)
        } else {
            60.0 * ((r - g) / d + 4.0)
        };
        let s = if max == 0.0 { 0.0 } else { d / max * 100.0 };
        (h, s)
    }

    /// RGB → (hue, saturation %), rounded to 0.1.
    pub fn rgb_to_hs(rgb: [i64; 3]) -> (f64, f64) {
        let (h, s) = rgb_to_hs_exact(rgb.map(|c| c as f64));
        ((h * 10.0).round() / 10.0, (s * 10.0).round() / 10.0)
    }

    /// Hue (degrees), saturation 0-1, value 0-1 → RGB.
    pub fn hsv_to_rgb(h: f64, s: f64, v: f64) -> [u8; 3] {
        let (s, v) = (s.clamp(0.0, 1.0), v.clamp(0.0, 1.0));
        let c = v * s;
        let hp = h.rem_euclid(360.0) / 60.0;
        let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
        let (r, g, b) = match hp as u32 {
            0 => (c, x, 0.0),
            1 => (x, c, 0.0),
            2 => (0.0, c, x),
            3 => (0.0, x, c),
            4 => (x, 0.0, c),
            _ => (c, 0.0, x),
        };
        let m = v - c;
        [r, g, b].map(|ch| ((ch + m) * 255.0).round().clamp(0.0, 255.0) as u8)
    }

    /// Hue / saturation % → RGB at full value.
    pub fn hs_to_rgb(h: f64, s: f64) -> [i64; 3] {
        hsv_to_rgb(h, s / 100.0, 1.0).map(i64::from)
    }

    /// CIE xy (full brightness) → sRGB.
    pub fn xy_to_rgb(x: f64, y: f64) -> [i64; 3] {
        if y <= 0.0 {
            return [255, 255, 255];
        }
        let z = 1.0 - x - y;
        let (yy, xx, zz) = (1.0, x / y, z / y);
        let mut r = xx * 1.656492 - yy * 0.354851 - zz * 0.255038;
        let mut g = -xx * 0.707196 + yy * 1.655397 + zz * 0.036152;
        let mut b = xx * 0.051713 - yy * 0.121364 + zz * 1.011530;
        let gamma = |c: f64| if c <= 0.0031308 { 12.92 * c } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
        r = gamma(r).max(0.0);
        g = gamma(g).max(0.0);
        b = gamma(b).max(0.0);
        let m = r.max(g).max(b);
        if m > 1.0 {
            r /= m;
            g /= m;
            b /= m;
        }
        [r, g, b].map(|c| (c * 255.0).round().clamp(0.0, 255.0) as i64)
    }

    /// sRGB → CIE xy (rounded to 4 decimals).
    pub fn rgb_to_xy(rgb: [i64; 3]) -> (f64, f64) {
        let lin = |c: i64| {
            let c = c as f64 / 255.0;
            if c > 0.04045 {
                ((c + 0.055) / 1.055).powf(2.4)
            } else {
                c / 12.92
            }
        };
        let (r, g, b) = (lin(rgb[0]), lin(rgb[1]), lin(rgb[2]));
        let x = r * 0.664511 + g * 0.154324 + b * 0.162028;
        let y = r * 0.283881 + g * 0.668433 + b * 0.047685;
        let z = r * 0.000088 + g * 0.072310 + b * 0.986039;
        let s = x + y + z;
        if s == 0.0 {
            return (0.3227, 0.329);
        }
        let r4 = |v: f64| (v * 10000.0).round() / 10000.0;
        (r4(x / s), r4(y / s))
    }
}

#[cfg(test)]
mod tests {
    use super::color::*;
    use super::*;
    use serde_json::json;

    fn d(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn parse_light_commands() {
        let c = LightCmd::parse("turn_on", &d(json!({"brightness_pct": 50, "transition": 2})), None).unwrap();
        assert_eq!((c.on, c.brightness, c.transition, c.brightness_pct()), (true, Some(128), Some(2.0), Some(50)));
        let c = LightCmd::parse("turn_on", &d(json!({"rgb_color": [255, 0, 0]})), None).unwrap();
        assert_eq!((c.hs, c.rgb), (Some((0.0, 100.0)), Some([255, 0, 0])));
        let c = LightCmd::parse("turn_on", &d(json!({"hs_color": [120, 100]})), None).unwrap();
        assert_eq!(c.rgb, Some([0, 255, 0]));
        let c = LightCmd::parse("turn_on", &d(json!({"color_temp": 250})), None).unwrap();
        assert_eq!(c.kelvin, Some(4000));
        let c = LightCmd::parse("turn_on", &d(json!({"brightness_step_pct": -10})), Some(100)).unwrap();
        assert_eq!(c.brightness, Some(75));
        assert!(!LightCmd::parse("turn_on", &d(json!({"brightness": 0})), None).unwrap().on);
        assert!(!LightCmd::parse("turn_off", &Map::new(), None).unwrap().on);
        assert!(LightCmd::parse("turn_on", &Map::new(), None).unwrap().is_plain_on());
        assert!(LightCmd::parse("blink", &Map::new(), None).is_err());
        let c = LightCmd::parse("turn_on", &d(json!({"effect": "Rainbow", "xy_color": [0.7, 0.3]})), None).unwrap();
        assert_eq!(c.effect.as_deref(), Some("Rainbow"));
        assert!(c.hs.is_some());
    }

    #[test]
    fn level_and_color_input() {
        let c = LightCmd::parse("turn_on", &d(json!({"brightness_pct": 50})), None).unwrap();
        assert_eq!(c.level, Some(0.5));
        let c = LightCmd::parse("turn_on", &d(json!({"brightness": 51})), None).unwrap();
        assert_eq!(c.level, Some(0.2));
        let c = LightCmd::parse("turn_on", &d(json!({"brightness_step": 400})), Some(10)).unwrap();
        assert_eq!((c.brightness, c.level), (Some(255), Some(1.0)));
        let c = LightCmd::parse("turn_on", &d(json!({"xy_color": [0.3, 0.4]})), None).unwrap();
        assert_eq!((c.xy, c.color_input), (Some((0.3, 0.4)), Some("xy")));
        let c = LightCmd::parse("turn_on", &d(json!({"hs_color": [30, 50]})), None).unwrap();
        assert_eq!((c.xy, c.color_input), (None, Some("hs")));
    }

    #[test]
    fn color_conversions() {
        assert_eq!(kelvin_to_mired(4000.0), 250.0);
        assert_eq!(mired_to_kelvin(250.0), 4000.0);
        assert_eq!(hsv_to_rgb(0.0, 1.0, 0.5), [128, 0, 0]);
        assert_eq!(hs_to_rgb(240.0, 100.0), [0, 0, 255]);
        let (h, s) = rgb_to_hs_exact([255.0, 127.5, 0.0]);
        assert!((h - 30.0).abs() < 1e-9 && (s - 100.0).abs() < 1e-9);
    }
}
