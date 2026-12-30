//! What is where on a touch panel: up to three pages of the room and the resting screen, each a
//! grid of 4 × 6 cells with blocks on it. Kept as the entry option `layout`; without one Alfred
//! lays out what the room has.

use super::panel;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const COLUMNS: u8 = 4;
pub const ROWS: u8 = 6;
/// Pages of the room.
pub const PAGES: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A device: a tap switches it.
    Tile,
    /// A device: a finger sets its brightness, temperature, position or volume.
    Slider,
    Clock,
    Weather,
    Days,
    /// The room's temperature: measured, then the heating plan.
    Curve,
    Temperature,
    /// Starts listening.
    Mic,
}

impl Kind {
    /// The letter the board knows it by (`firmware/esphome/screens/panel.h`).
    fn letter(self) -> char {
        match self {
            Kind::Tile => 't',
            Kind::Slider => 's',
            Kind::Clock => 'c',
            Kind::Weather => 'w',
            Kind::Days => 'd',
            Kind::Curve => 'g',
            Kind::Temperature => 'r',
            Kind::Mic => 'm',
        }
    }
    pub fn is_device(self) -> bool {
        matches!(self, Kind::Tile | Kind::Slider)
    }
    /// Whether it can be drawn (and hit with a finger) at this size.
    fn fits(self, w: u8, h: u8) -> bool {
        match self {
            Kind::Mic => true,
            Kind::Slider => w >= 2 || h >= 2,
            Kind::Curve => w >= 3 && h >= 2,
            _ => w >= 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    pub kind: Kind,
    pub x: u8,
    pub y: u8,
    pub w: u8,
    pub h: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layout {
    #[serde(default)]
    pub pages: Vec<Vec<Block>>,
    #[serde(default)]
    pub rest: Vec<Block>,
}

/// Why a layout cannot be used.
#[derive(Debug, PartialEq)]
pub enum Wrong {
    /// Not a layout, blocks over each other or off the screen, too many pages.
    Shape,
    /// A button or slider without a device.
    NoDevice,
    /// A slider for something that only switches.
    NoSlider(String),
}

/// Domains a slider can set.
pub const SLIDES: &[&str] = &["light", "climate", "cover", "fan", "media_player"];

impl Layout {
    /// The saved layout; `None`: none, Alfred decides.
    pub fn of(v: Option<&Value>) -> Result<Option<Self>, Wrong> {
        let Some(v) = v.filter(|v| !v.is_null() && v.as_str() != Some("")) else { return Ok(None) };
        let l: Self = serde_json::from_value(v.clone()).map_err(|_| Wrong::Shape)?;
        l.check()?;
        Ok(Some(l))
    }

    fn check(&self) -> Result<(), Wrong> {
        if self.pages.len() > PAGES {
            return Err(Wrong::Shape);
        }
        for blocks in self.screens() {
            let mut taken = [[false; COLUMNS as usize]; ROWS as usize];
            for b in blocks {
                let inside = |from: u8, size: u8, all: u8| size > 0 && from.checked_add(size).is_some_and(|to| to <= all);
                if !inside(b.x, b.w, COLUMNS) || !inside(b.y, b.h, ROWS) || !b.kind.fits(b.w, b.h) {
                    return Err(Wrong::Shape);
                }
                for row in &mut taken[b.y as usize..(b.y + b.h) as usize] {
                    for cell in &mut row[b.x as usize..(b.x + b.w) as usize] {
                        if std::mem::replace(cell, true) {
                            return Err(Wrong::Shape);
                        }
                    }
                }
                if b.kind.is_device() {
                    let e = b.entity.as_deref().filter(|e| !e.is_empty()).ok_or(Wrong::NoDevice)?;
                    if b.kind == Kind::Slider && !SLIDES.contains(&panel::domain_of(e)) {
                        return Err(Wrong::NoSlider(e.to_owned()));
                    }
                }
            }
        }
        Ok(())
    }

    fn screens(&self) -> impl Iterator<Item = &Vec<Block>> {
        self.pages.iter().chain([&self.rest])
    }

    /// Its devices, each once.
    pub fn entities(&self) -> Vec<String> {
        let mut out: Vec<String> = vec![];
        for e in self.screens().flatten().filter(|b| b.kind.is_device()).filter_map(|b| b.entity.as_ref()) {
            if !out.contains(e) {
                out.push(e.clone());
            }
        }
        out
    }

    pub fn has(&self, kinds: &[Kind]) -> bool {
        self.screens().flatten().any(|b| kinds.contains(&b.kind))
    }

    /// As the board reads it: `page letter x,y,w,h,slot;…`. A device not among `shown` leaves a gap.
    pub fn encode(&self, shown: &[&str]) -> String {
        let one = |page: usize, b: &Block| {
            let slot = match b.kind.is_device() {
                true => shown.iter().position(|e| Some(*e) == b.entity.as_deref())? as i32,
                false => -1,
            };
            Some(format!("{page}{}{},{},{},{},{slot}", b.kind.letter(), b.x, b.y, b.w, b.h))
        };
        let pages = self.pages.iter().take(PAGES).enumerate().flat_map(|(i, p)| p.iter().map(move |b| (i, b)));
        pages.chain(self.rest.iter().map(|b| (PAGES, b))).filter_map(|(i, b)| one(i, b)).collect::<Vec<_>>().join(";")
    }

    /// For a room with these devices: four to a page, the time above, the microphone below.
    pub fn automatic(devices: &[String], weather: bool, thermometer: bool) -> Self {
        let block = |kind, x, y, w, h| Block { kind, x, y, w, h, entity: None };
        let pages = devices.len().div_ceil(4).clamp(1, PAGES);
        let page = |n: usize| {
            let mut out = vec![block(Kind::Clock, 0, 0, 2, 1)];
            if weather {
                out.push(block(Kind::Weather, 2, 0, 2, 1));
            }
            for (i, e) in devices.iter().skip(n * 4).take(4).enumerate() {
                out.push(Block { entity: Some(e.clone()), ..block(Kind::Tile, (i % 2) as u8 * 2, 1 + (i / 2) as u8 * 2, 2, 2) });
            }
            out.extend([block(Kind::Temperature, 0, 5, 3, 1), block(Kind::Mic, 3, 5, 1, 1)]);
            out
        };
        let rest = match (weather, thermometer) {
            (true, true) => vec![
                block(Kind::Clock, 0, 0, 4, 2),
                block(Kind::Curve, 0, 2, 4, 2),
                block(Kind::Weather, 0, 4, 2, 1),
                block(Kind::Temperature, 2, 4, 2, 1),
                block(Kind::Days, 0, 5, 4, 1),
            ],
            (true, false) => vec![block(Kind::Clock, 0, 0, 4, 2), block(Kind::Weather, 0, 2, 4, 2), block(Kind::Days, 0, 4, 4, 2)],
            (false, true) => vec![block(Kind::Clock, 0, 0, 4, 2), block(Kind::Curve, 0, 2, 4, 3), block(Kind::Temperature, 0, 5, 4, 1)],
            (false, false) => vec![block(Kind::Clock, 0, 0, 4, 6)],
        };
        Self { pages: (0..pages).map(page).collect(), rest }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn page(blocks: Value) -> Result<Option<Layout>, Wrong> {
        Layout::of(Some(&json!({ "pages": [blocks] })))
    }

    #[test]
    fn what_is_a_layout() {
        assert_eq!(Layout::of(None), Ok(None));
        assert_eq!(Layout::of(Some(&Value::Null)), Ok(None));
        assert_eq!(Layout::of(Some(&json!("x"))), Err(Wrong::Shape));
        let tile = json!({"kind": "tile", "x": 0, "y": 0, "w": 2, "h": 2, "entity": "light.a"});
        assert!(page(json!([tile, {"kind": "clock", "x": 2, "y": 0, "w": 2, "h": 1}])).is_ok());
        for (blocks, wrong) in [
            (json!([tile, {"kind": "clock", "x": 1, "y": 1, "w": 2, "h": 1}]), Wrong::Shape),
            (json!([{"kind": "clock", "x": 3, "y": 0, "w": 2, "h": 1}]), Wrong::Shape),
            (json!([{"kind": "clock", "x": 255, "y": 0, "w": 2, "h": 1}]), Wrong::Shape),
            (json!([{"kind": "clock", "x": 0, "y": 5, "w": 2, "h": 2}]), Wrong::Shape),
            (json!([{"kind": "curve", "x": 0, "y": 0, "w": 2, "h": 2}]), Wrong::Shape),
            (json!([{"kind": "mic", "x": 0, "y": 0, "w": 0, "h": 1}]), Wrong::Shape),
            (json!([{"kind": "tile", "x": 0, "y": 0, "w": 2, "h": 1}]), Wrong::NoDevice),
            (json!([{"kind": "slider", "x": 0, "y": 0, "w": 2, "h": 1, "entity": "switch.a"}]), Wrong::NoSlider("switch.a".into())),
        ] {
            assert_eq!(page(blocks.clone()), Err(wrong), "{blocks}");
        }
        assert_eq!(Layout::of(Some(&json!({"pages": [[], [], [], []]}))), Err(Wrong::Shape));
    }

    #[test]
    fn sent_to_the_board() {
        let l = Layout::of(Some(&json!({
            "pages": [[{"kind": "tile", "x": 0, "y": 0, "w": 2, "h": 2, "entity": "light.gone"}, {"kind": "slider", "x": 0, "y": 2, "w": 4, "h": 1, "entity": "light.a"}]],
            "rest": [{"kind": "clock", "x": 0, "y": 0, "w": 4, "h": 2}, {"kind": "tile", "x": 0, "y": 2, "w": 2, "h": 1, "entity": "light.a"}]
        })))
        .unwrap()
        .unwrap();
        assert_eq!(l.entities(), ["light.gone", "light.a"]);
        assert_eq!(l.encode(&["light.a"]), "0s0,2,4,1,0;3c0,0,4,2,-1;3t0,2,2,1,0");
    }

    #[test]
    fn automatic_layouts_are_valid() {
        for n in [0usize, 1, 4, 5, 12, 20] {
            let ids: Vec<String> = (0..n).map(|i| format!("light.l{i}")).collect();
            for (weather, thermometer) in [(true, true), (true, false), (false, true), (false, false)] {
                let l = Layout::automatic(&ids, weather, thermometer);
                assert_eq!(l.check(), Ok(()));
                assert_eq!(l.pages.len(), n.div_ceil(4).clamp(1, 3));
                assert_eq!(l.entities().len(), n.min(12));
                assert_eq!(l.has(&[Kind::Weather, Kind::Days]), weather);
            }
        }
    }
}
