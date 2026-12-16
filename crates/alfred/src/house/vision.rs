//! Floor plan photo / scan / PDF → structured plan, via the configured
//! vision-capable AI provider. The model only extracts JSON; the hub
//! normalises, scales, validates and matches areas (see `import::from_extracted`).
//!
//! After the first transcription the hub draws the plan (see `render`) and
//! shows the model its own drawing next to the user's picture, with an area
//! check against the m² written on the sheet, for a few correction rounds.

use super::geom::{self, Pt};
use super::import::{self, Imported, Options};
use super::render;
use crate::ai::provider::{self, Attachment, ProviderCfg};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use base64::Engine as _;
use serde_json::Value;

pub const SYSTEM: &str = "You read architectural floor plans (photos, scans, sketches, PDF pages) and transcribe them into JSON. \
Reply with ONLY one JSON object, no prose, no code fences.";

/// Self-check rounds after the first transcription (each one sends two images).
pub const REFINE_ROUNDS: usize = 3;

const SCHEMA: &str = r#"{"units": "m" | "px",
  "scale_reference": {"description": string, "px": number} | null,
  "north_deg": number | null,   // bearing plan-up points to, only if a north arrow is drawn
  "unit": string | null,        // which dwelling of a multi-unit sheet you transcribed (e.g. "C")
  "floors": [{"name": string, "level": int, "height_m": number | null,
     "rooms": [{"name": string (as written, else a sensible name), "kind": "living|kitchen|bedroom|bathroom|wc|hall|landing|office|garage|balcony|terrace|boiler|storage|other",
                "area_m2": number | null (the area written for this room on the plan or in its area table),
                "polygon": [[x, y], ...]}],
     "doors": [{"at": [x, y] (centre of the opening on the wall), "width": number}],
     "windows": [{"at": [x, y], "width": number}],
     "stairs": [{"polygon": [[x, y], ...]}]}],
  "notes": string   // anything uncertain, one or two sentences
}"#;

pub fn prompt(hint: Option<&str>) -> String {
    format!(
        r#"Transcribe this floor plan.

Coordinates: x grows to the right, y grows DOWN, as in the picture. Put the top-left corner of the building near (0, 0).
- If the plan shows dimension labels (e.g. "4.20", "420", "4,2 m"), use them: "units": "m" and all coordinates in metres.
- If there are no readable dimensions, use picture pixels: "units": "px", and give "scale_reference": {{"description": "<a wall the user can measure, e.g. 'the bottom wall of the living room'>", "px": <its length in pixels>}}.
- Copy every room area written on the sheet (labels like "27.00 m²" or an area table) into "area_m2"; the hub uses them to scale and check the drawing. Room proportions must match those areas.
- Rooms share walls: use the wall centre lines so neighbouring rooms touch exactly; outlines must be closed and must not overlap.
- Terraces, balconies and patios are rooms too (kind terrace / balcony), drawn where they are.
- Include every door, window and staircase you can see.
- Several floors on one sheet = several entries in "floors" (level 0 = ground).
- A sheet with several dwellings (semi-detached halves, units A/B/C/D, mirrored copies): transcribe ONLY ONE dwelling, the one the user hint names, else the first one; say which in "unit" and "notes".

Schema:
{SCHEMA}{}"#,
        hint_text(hint)
    )
}

fn hint_text(hint: Option<&str>) -> String {
    hint.map(|h| format!("\n\nUser hint: {}", h.chars().take(500).collect::<String>())).unwrap_or_default()
}

fn refine_prompt(current: &Value, legend: &str, check: &str, hint: Option<&str>) -> String {
    format!(
        r#"Image 1 is the user's floor plan. Image 2 is the hub's drawing of your transcription below: floors left to right, grey = stairs or outdoor, red bars = doors, blue bars = windows, black numbers = rooms:
{legend}
{check}
Compare the two images carefully: room shapes and proportions, positions relative to each other, the outer outline, missing or extra rooms, doors, windows and stairs. Remember: only one dwelling.

Your transcription:
{current}

Reply with ONLY this JSON object:
{{"done": true | false,   // true when the drawing already matches the plan well; then omit "plan"
  "changes": string,      // what you fixed, one sentence
  "plan": <the full corrected transcription, same schema and units as before>}}{}"#,
        hint_text(hint)
    )
}

/// One vision completion: images/PDF in (in order), raw text out. Faked in tests.
#[async_trait]
pub trait VisionModel: Send + Sync {
    async fn read(&self, system: &str, prompt: &str, images: &[Attachment]) -> Result<String>;
}

/// The configured AI provider.
pub struct ProviderVision(pub ProviderCfg);

#[async_trait]
impl VisionModel for ProviderVision {
    async fn read(&self, system: &str, prompt: &str, images: &[Attachment]) -> Result<String> {
        let mut msgs = vec![];
        provider::push_user_with_attachments(&self.0.kind, &mut msgs, prompt, images)?;
        let turn = provider::complete(&self.0, system, &mut msgs, &[]).await?;
        if turn.refused {
            anyhow::bail!("the model declined to read this image");
        }
        Ok(turn.text)
    }
}

/// Rooms of an extracted answer in the order `from_extracted` keeps them: (name, polygon, written area).
fn raw_rooms(v: &Value) -> Vec<(String, Vec<Pt>, Option<f64>)> {
    let v = v.get("plan").unwrap_or(v);
    let poly = |r: &Value| -> Option<Vec<Pt>> {
        if let Some(a) = r.get("polygon").and_then(Value::as_array) {
            return a.iter().map(|p| Some([p.get(0)?.as_f64()?, p.get(1)?.as_f64()?])).collect();
        }
        let a = r.get("rect")?.as_array()?;
        let (x, y, w, h) = (a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2)?.as_f64()?, a.get(3)?.as_f64()?);
        Some(vec![[x, y], [x + w, y], [x + w, y + h], [x, y + h]])
    };
    let mut out = vec![];
    for f in v.get("floors").and_then(Value::as_array).into_iter().flatten() {
        for r in f.get("rooms").and_then(Value::as_array).into_iter().flatten() {
            if let Some(p) = poly(r) {
                let name = r.get("name").and_then(Value::as_str).unwrap_or("Room").to_owned();
                let written = r.get("area_m2").or_else(|| r.get("area")).and_then(Value::as_f64).filter(|a| *a > 0.0);
                out.push((name, p, written));
            }
        }
    }
    out
}

fn is_px(v: &Value) -> bool {
    v.get("plan").unwrap_or(v).get("units").and_then(Value::as_str).is_some_and(|u| u.starts_with("px") || u.starts_with("pix"))
}

/// Drawn-area / written-area ratio over the rooms that have a written area, in answer units².
fn area_fit(v: &Value) -> Option<f64> {
    let (drawn, written) = raw_rooms(v).iter().filter_map(|(_, p, w)| w.map(|w| (geom::area(p), w))).fold((0.0, 0.0), |(d, w), (a, b)| (d + a, w + b));
    (written > 0.0 && drawn > 0.0).then_some(drawn / written)
}

/// Scale a pixel answer from the written room areas when nothing else gives the scale.
fn build(v: &Value, opts: &Options) -> Result<Imported> {
    let mut o = opts.clone();
    if is_px(v) && o.px_per_m.is_none() && o.known_length_m.is_none() {
        if let Some(fit) = area_fit(v) {
            o.px_per_m = Some(fit.sqrt());
        }
    }
    let mut imp = import::from_extracted(v, &o)?;
    if o.px_per_m != opts.px_per_m {
        imp.notes = format!("{} Scaled from the room areas written on the plan.", imp.notes).trim().to_owned();
    }
    Ok(imp)
}

/// Text check of drawn vs written room areas, numbered like the render legend.
fn area_check(v: &Value) -> String {
    let rooms = raw_rooms(v);
    let Some(fit) = area_fit(v) else { return String::new() };
    let mut lines = vec![];
    if !is_px(v) && (fit - 1.0).abs() > 0.1 {
        lines.push(format!(
            "Overall, rooms are drawn {:.0}% {} than their written areas: check the scale.",
            (fit - 1.0).abs() * 100.0,
            if fit > 1.0 { "larger" } else { "smaller" }
        ));
    }
    for (i, (name, p, w)) in rooms.iter().enumerate() {
        let Some(w) = w else { continue };
        let drawn = geom::area(p) / fit;
        let off = drawn / w - 1.0;
        if off.abs() > 0.1 {
            lines.push(format!("Room {} {name}: written {w:.1} m², drawn {drawn:.1} m² ({:+.0}%).", i + 1, off * 100.0));
        }
    }
    if lines.is_empty() {
        "Area check: every room with a written area matches it within 10%.".into()
    } else {
        format!("Area check (relative to the other rooms):\n{}", lines.join("\n"))
    }
}

fn usable(i: &Imported) -> bool {
    i.plan.floors.iter().any(|f| !f.rooms.is_empty())
}

/// Extract a draft plan from an image / PDF page, then let the model compare
/// a drawing of its answer with the picture for up to `rounds` corrections.
/// Retries the first read once when the answer is not usable JSON.
pub async fn extract(model: &dyn VisionModel, media_type: &str, data_b64: &str, opts: &Options, hint: Option<&str>, rounds: usize) -> Result<Imported> {
    let source = Attachment { name: "floor-plan".into(), media_type: media_type.into(), data: data_b64.into() };
    let p = prompt(hint);
    let mut last = anyhow!("no answer");
    let mut first = None;
    for attempt in 0..2 {
        let ask = if attempt == 0 { p.clone() } else { format!("{p}\n\nYour previous answer was unusable ({last}). Reply with the JSON object only.") };
        let text = model.read(SYSTEM, &ask, std::slice::from_ref(&source)).await?;
        let parsed = crate::ai::extract_json(&text).ok_or_else(|| anyhow!("no JSON in the answer"));
        match parsed.and_then(|v| build(&v, opts).map(|i| (v, i))) {
            Ok((v, i)) if usable(&i) => {
                first = Some((v, i));
                break;
            }
            Ok(_) => last = anyhow!("no rooms found"),
            Err(e) => last = e,
        }
    }
    let (mut v, mut imp) = first.ok_or_else(|| last.context("could not read a floor plan from this picture"))?;
    let mut log = vec![];
    for round in 1..=rounds {
        let Ok(r) = render::render(&imp.plan) else { break };
        let legend = r.legend.iter().map(|l| format!("{}: {} ({})", l.n, l.name, l.floor)).collect::<Vec<_>>().join("\n");
        let drawing =
            Attachment { name: "hub-drawing.png".into(), media_type: "image/png".into(), data: base64::engine::general_purpose::STANDARD.encode(&r.png) };
        let ask = refine_prompt(&v, &legend, &area_check(&v), hint);
        let text = match model.read(SYSTEM, &ask, &[source.clone(), drawing]).await {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!("house vision: self-check round {round} failed: {e:#}");
                break;
            }
        };
        let Some(ans) = crate::ai::extract_json(&text) else { break };
        let changes = ans.get("changes").and_then(Value::as_str).unwrap_or_default().trim().to_owned();
        let Some(next) = ans.get("plan").filter(|_| ans.get("done").and_then(Value::as_bool) != Some(true)) else {
            log.push(format!("check {round}: matches"));
            break;
        };
        match build(next, opts) {
            Ok(i) if usable(&i) => {
                v = next.clone();
                imp = i;
                log.push(format!("check {round}: {}", if changes.is_empty() { "corrected" } else { &changes }));
            }
            _ => break,
        }
    }
    if !log.is_empty() {
        imp.notes = format!("{} Self-check against the picture: {}.", imp.notes, log.join("; ")).trim().to_owned();
    }
    Ok(imp)
}
