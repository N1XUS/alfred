//! OPACK, Apple's compact binary serialization used by the Companion link
//! protocol (`_companion-link._tcp`). Byte layout as documented by pyatv:
//!
//! | tag            | value                                              |
//! |----------------|----------------------------------------------------|
//! | `01` / `02`    | true / false                                       |
//! | `03`           | terminator of an endless array / dict              |
//! | `04`           | null                                               |
//! | `05`           | UUID (16 bytes)                                    |
//! | `08`–`2F`      | integer 0–39                                       |
//! | `30`–`33`      | unsigned integer, 1 / 2 / 4 / 8 bytes LE           |
//! | `35` / `36`    | float32 / float64 LE                               |
//! | `40`–`60`      | string, length 0–32 inline                         |
//! | `61`–`64`      | string, length in 1 / 2 / 3 / 4 bytes LE           |
//! | `70`–`90`      | data, length 0–32 inline                           |
//! | `91`–`94`      | data, length in 1 / 2 / 4 / 8 bytes LE             |
//! | `A0`–`C0`      | back-reference to an earlier value (index 0–32)    |
//! | `C1`–`C4`      | back-reference, index in 1 / 2 / 3 / 4 bytes LE    |
//! | `D0`–`DE`/`DF` | array of 0–14 items / endless (until `03`)         |
//! | `E0`–`EE`/`EF` | dict of 0–14 pairs / endless (until `03`)          |
//!
//! The encoder never emits back-references (inline values are always valid);
//! the decoder resolves them like pyatv (every decoded scalar whose encoding
//! is longer than one byte is remembered once). Not verified against real
//! hardware yet: this is groundwork for a future Companion client and is not
//! used by the integration.

use anyhow::{anyhow, bail, Result};

#[derive(Debug, Clone, PartialEq)]
pub enum Opack {
    Null,
    Bool(bool),
    Int(u64),
    Float(f64),
    Str(String),
    Data(Vec<u8>),
    Uuid([u8; 16]),
    Array(Vec<Opack>),
    Dict(Vec<(Opack, Opack)>),
}

impl Opack {
    pub fn str(s: &str) -> Self {
        Self::Str(s.to_owned())
    }
    /// Dict lookup by string key.
    pub fn get(&self, key: &str) -> Option<&Opack> {
        match self {
            Self::Dict(d) => d.iter().find(|(k, _)| matches!(k, Opack::Str(s) if s == key)).map(|(_, v)| v),
            _ => None,
        }
    }
}

const MAX_DEPTH: usize = 32;

fn sized_len(out: &mut Vec<u8>, inline_base: u8, sized: [u8; 4], widths: [usize; 4], len: usize) {
    if len <= 0x20 {
        out.push(inline_base + len as u8);
        return;
    }
    for (tag, w) in sized.iter().zip(widths) {
        if w >= 8 || len < (1usize << (8 * w)) {
            out.push(*tag);
            out.extend_from_slice(&(len as u64).to_le_bytes()[..w]);
            return;
        }
    }
}

pub fn encode(v: &Opack) -> Vec<u8> {
    let mut out = vec![];
    enc(v, &mut out);
    out
}

fn enc(v: &Opack, out: &mut Vec<u8>) {
    match v {
        Opack::Bool(true) => out.push(0x01),
        Opack::Bool(false) => out.push(0x02),
        Opack::Null => out.push(0x04),
        Opack::Uuid(u) => {
            out.push(0x05);
            out.extend_from_slice(u);
        }
        Opack::Int(n) if *n < 0x28 => out.push(0x08 + *n as u8),
        Opack::Int(n) => {
            let n = *n;
            let (tag, w) = if n <= 0xFF {
                (0x30, 1)
            } else if n <= 0xFFFF {
                (0x31, 2)
            } else if n <= 0xFFFF_FFFF {
                (0x32, 4)
            } else {
                (0x33, 8)
            };
            out.push(tag);
            out.extend_from_slice(&n.to_le_bytes()[..w]);
        }
        Opack::Float(f) => {
            out.push(0x36);
            out.extend_from_slice(&f.to_le_bytes());
        }
        Opack::Str(s) => {
            sized_len(out, 0x40, [0x61, 0x62, 0x63, 0x64], [1, 2, 3, 4], s.len());
            out.extend_from_slice(s.as_bytes());
        }
        Opack::Data(d) => {
            sized_len(out, 0x70, [0x91, 0x92, 0x93, 0x94], [1, 2, 4, 8], d.len());
            out.extend_from_slice(d);
        }
        Opack::Array(a) => {
            if a.len() < 0x0F {
                out.push(0xD0 + a.len() as u8);
                a.iter().for_each(|x| enc(x, out));
            } else {
                out.push(0xDF);
                a.iter().for_each(|x| enc(x, out));
                out.push(0x03);
            }
        }
        Opack::Dict(d) => {
            let small = d.len() < 0x0F;
            out.push(if small { 0xE0 + d.len() as u8 } else { 0xEF });
            for (k, v) in d {
                enc(k, out);
                enc(v, out);
            }
            if !small {
                out.push(0x03);
            }
        }
    }
}

/// Decode one value; the whole buffer must be consumed.
pub fn decode(buf: &[u8]) -> Result<Opack> {
    let mut d = Decoder { buf, pos: 0, objects: vec![] };
    let v = d.value(0)?.ok_or_else(|| anyhow!("opack: unexpected terminator"))?;
    if d.pos != buf.len() {
        bail!("opack: {} trailing bytes", buf.len() - d.pos);
    }
    Ok(v)
}

struct Decoder<'a> {
    buf: &'a [u8],
    pos: usize,
    objects: Vec<Opack>,
}

impl Decoder<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8]> {
        let end = self.pos.checked_add(n).filter(|e| *e <= self.buf.len()).ok_or_else(|| anyhow!("opack: truncated"))?;
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn uint(&mut self, w: usize) -> Result<u64> {
        let b = self.take(w)?;
        let mut a = [0u8; 8];
        a[..w].copy_from_slice(b);
        Ok(u64::from_le_bytes(a))
    }
    fn len(&mut self, w: usize) -> Result<usize> {
        let n = self.uint(w)?;
        usize::try_from(n).ok().filter(|n| *n <= self.buf.len()).ok_or_else(|| anyhow!("opack: length out of range"))
    }

    /// `None` = terminator (`03`).
    fn value(&mut self, depth: usize) -> Result<Option<Opack>> {
        if depth > MAX_DEPTH {
            bail!("opack: nesting too deep");
        }
        let start = self.pos;
        let tag = *self.take(1)?.first().expect("one byte");
        let mut remember = true;
        let v = match tag {
            0x01 => Opack::Bool(true),
            0x02 => Opack::Bool(false),
            0x03 => return Ok(None),
            0x04 => Opack::Null,
            0x05 => Opack::Uuid(self.take(16)?.try_into().expect("16 bytes")),
            0x08..=0x2F => Opack::Int((tag - 0x08) as u64),
            0x30..=0x33 => Opack::Int(self.uint(1 << (tag - 0x30))?),
            0x35 => Opack::Float(f32::from_le_bytes(self.take(4)?.try_into().expect("4 bytes")) as f64),
            0x36 => Opack::Float(f64::from_le_bytes(self.take(8)?.try_into().expect("8 bytes"))),
            0x40..=0x64 => {
                let n = if tag <= 0x60 { (tag - 0x40) as usize } else { self.len((tag - 0x60) as usize)? };
                let s = std::str::from_utf8(self.take(n)?).map_err(|_| anyhow!("opack: invalid utf-8"))?;
                Opack::Str(s.to_owned())
            }
            0x70..=0x94 => {
                let n = match tag {
                    0x70..=0x90 => (tag - 0x70) as usize,
                    0x91 => self.len(1)?,
                    0x92 => self.len(2)?,
                    0x93 => self.len(4)?,
                    _ => self.len(8)?,
                };
                Opack::Data(self.take(n)?.to_vec())
            }
            0xA0..=0xC4 => {
                let i = if tag <= 0xC0 { (tag - 0xA0) as usize } else { self.len((tag - 0xC0) as usize)? };
                remember = false;
                self.objects.get(i).cloned().ok_or_else(|| anyhow!("opack: dangling reference {i}"))?
            }
            0xD0..=0xDF => {
                remember = false;
                let mut a = vec![];
                if tag == 0xDF {
                    while let Some(x) = self.value(depth + 1)? {
                        a.push(x);
                    }
                } else {
                    for _ in 0..(tag - 0xD0) {
                        a.push(self.value(depth + 1)?.ok_or_else(|| anyhow!("opack: terminator inside a counted array"))?);
                    }
                }
                Opack::Array(a)
            }
            0xE0..=0xEF => {
                remember = false;
                let mut d = vec![];
                if tag == 0xEF {
                    while let Some(k) = self.value(depth + 1)? {
                        let v = self.value(depth + 1)?.ok_or_else(|| anyhow!("opack: dict key without value"))?;
                        d.push((k, v));
                    }
                } else {
                    for _ in 0..(tag - 0xE0) {
                        let k = self.value(depth + 1)?.ok_or_else(|| anyhow!("opack: terminator inside a counted dict"))?;
                        let v = self.value(depth + 1)?.ok_or_else(|| anyhow!("opack: dict key without value"))?;
                        d.push((k, v));
                    }
                }
                Opack::Dict(d)
            }
            t => bail!("opack: unsupported tag 0x{t:02x}"),
        };
        if remember && self.pos - start > 1 && !self.objects.contains(&v) {
            self.objects.push(v.clone());
        }
        Ok(Some(v))
    }
}
