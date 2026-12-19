//! Download, check and unpack the pinned files. Everything is written below a temporary
//! directory and renamed into place at the end, so a half-finished install is never used.

use super::manifest::Artifact;
use crate::i18n::{self, Msg};
use anyhow::{anyhow, bail, Context as _, Result};
use futures::StreamExt;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Give up when no data arrives for this long.
const STALL: Duration = Duration::from_secs(60);
/// Files in one archive (the real ones have up to 16).
const MAX_FILES: usize = 200;

/// The user pressed Cancel (not an error to show).
#[derive(Debug, thiserror::Error)]
#[error("cancelled")]
pub struct Cancelled;

/// Stream `a` to `dest`, checking size and SHA-256. `progress` gets the bytes so far.
pub async fn download(http: &reqwest::Client, a: &Artifact, dest: &Path, cancel: &CancellationToken, progress: impl Fn(u64)) -> Result<()> {
    let offline = |e: reqwest::Error| {
        tracing::warn!("voice: download {}: {e:#}", a.url);
        i18n::error(Msg::new("voice.engine.error.no_internet"))
    };
    let damaged = || i18n::error(Msg::new("voice.engine.error.damaged"));
    let work = async {
        let r = http.get(&a.url).send().await.and_then(|r| r.error_for_status()).map_err(offline)?;
        if r.content_length().is_some_and(|n| n != a.size) {
            return Err(damaged());
        }
        let mut f = tokio::fs::File::create(dest).await.map_err(disk_error)?;
        let (mut hash, mut n) = (Sha256::new(), 0u64);
        let mut body = r.bytes_stream();
        loop {
            let c = match tokio::time::timeout(STALL, body.next()).await {
                Err(_) => return Err(i18n::error(Msg::new("voice.engine.error.no_internet"))),
                Ok(None) => break,
                Ok(Some(c)) => c.map_err(offline)?,
            };
            n += c.len() as u64;
            if n > a.size {
                return Err(damaged());
            }
            hash.update(&c);
            tokio::io::AsyncWriteExt::write_all(&mut f, &c).await.map_err(disk_error)?;
            progress(n);
        }
        f.sync_all().await.map_err(disk_error)?;
        if n != a.size || hex::encode(hash.finalize()) != a.sha256 {
            tracing::warn!("voice: {} does not match its pinned checksum ({n} of {} bytes)", a.url, a.size);
            return Err(damaged());
        }
        Ok(())
    };
    tokio::select! {
        r = work => r,
        _ = cancel.cancelled() => Err(Cancelled.into()),
    }
}

/// A full disk gets its own message; anything else stays technical.
pub fn disk_error(e: std::io::Error) -> anyhow::Error {
    if e.kind() == std::io::ErrorKind::StorageFull {
        i18n::error(Msg::new("voice.engine.error.disk_full"))
    } else {
        anyhow::Error::from(e).context("voice: write to disk")
    }
}

struct Entry {
    path: PathBuf,
    method: u16,
    crc: u32,
    packed: u64,
    size: u64,
    offset: u64,
}

fn u16_at(b: &[u8], i: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(b.get(i..i + 2).ok_or_else(|| anyhow!("zip: truncated"))?.try_into()?))
}

fn u32_at(b: &[u8], i: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(b.get(i..i + 4).ok_or_else(|| anyhow!("zip: truncated"))?.try_into()?))
}

/// `name` as a path below the archive's `root`; `None` for directories. Anything that could
/// leave the target directory is an error.
fn safe_path(name: &str, root: &str) -> Result<Option<PathBuf>> {
    let bad = || anyhow!("zip: unsafe path {name:?}");
    if name.is_empty() || name.contains(['\\', '\0', ':']) || name.starts_with('/') || !name.split('/').all(|p| p != "." && p != "..") {
        return Err(bad());
    }
    let rest = name.strip_prefix(root).and_then(|r| r.strip_prefix('/')).ok_or_else(bad)?;
    if rest.is_empty() || rest.ends_with('/') {
        return Ok(None);
    }
    let p = PathBuf::from(rest);
    if !p.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(bad());
    }
    Ok(Some(p))
}

/// Files of a zip archive (central directory). Plain zip only: no zip64, encryption or links.
fn entries(f: &mut File, root: &str, max_bytes: u64) -> Result<Vec<Entry>> {
    let len = f.seek(SeekFrom::End(0))?;
    let tail = len.min(65_557);
    f.seek(SeekFrom::Start(len - tail))?;
    let mut t = vec![0; tail as usize];
    f.read_exact(&mut t)?;
    let end = (0..t.len().saturating_sub(21)).rev().find(|&i| t[i..].starts_with(b"PK\x05\x06")).ok_or_else(|| anyhow!("zip: no directory"))?;
    let (count, size, start) = (u16_at(&t, end + 10)? as usize, u32_at(&t, end + 12)? as u64, u32_at(&t, end + 16)? as u64);
    if count > MAX_FILES || size > 1 << 20 || start + size > len {
        bail!("zip: directory out of bounds");
    }
    f.seek(SeekFrom::Start(start))?;
    let mut d = vec![0; size as usize];
    f.read_exact(&mut d)?;
    let (mut i, mut total, mut out, mut seen) = (0, 0u64, vec![], HashSet::new());
    for _ in 0..count {
        if u32_at(&d, i)? != 0x0201_4b50 {
            bail!("zip: bad directory entry");
        }
        let (made_by, flags, method) = (u16_at(&d, i + 4)?, u16_at(&d, i + 8)?, u16_at(&d, i + 10)?);
        let (crc, packed, size) = (u32_at(&d, i + 16)?, u32_at(&d, i + 20)? as u64, u32_at(&d, i + 24)? as u64);
        let (n, x, c) = (u16_at(&d, i + 28)? as usize, u16_at(&d, i + 30)? as usize, u16_at(&d, i + 32)? as usize);
        let (attrs, offset) = (u32_at(&d, i + 38)?, u32_at(&d, i + 42)? as u64);
        let name = std::str::from_utf8(d.get(i + 46..i + 46 + n).ok_or_else(|| anyhow!("zip: truncated"))?).context("zip: file name")?;
        i += 46 + n + x + c;
        // Unix mode: only regular files and directories (no symlinks, devices…).
        let kind = (attrs >> 16) & 0o170_000;
        if made_by >> 8 == 3 && !matches!(kind, 0 | 0o100_000 | 0o040_000) {
            bail!("zip: {name:?} is not a regular file");
        }
        let Some(path) = safe_path(name, root)? else { continue };
        if flags & 1 != 0 || !matches!(method, 0 | 8) {
            bail!("zip: {name:?} uses an unsupported format");
        }
        total += size;
        if total > max_bytes || !seen.insert(path.clone()) {
            bail!("zip: contents are not what was expected");
        }
        out.push(Entry { path, method, crc, packed, size, offset });
    }
    Ok(out)
}

struct Crc<W> {
    out: W,
    crc: crc32fast::Hasher,
}

impl<W: Write> Write for Crc<W> {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        let n = self.out.write(b)?;
        self.crc.update(&b[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.out.flush()
    }
}

/// Unpack the files below `root` of `zip` into the new directory `dest` (at most `max_bytes`).
pub fn unzip(zip: &Path, root: &str, dest: &Path, max_bytes: u64, cancelled: &dyn Fn() -> bool) -> Result<()> {
    let mut f = File::open(zip)?;
    let list = entries(&mut f, root, max_bytes)?;
    std::fs::create_dir_all(dest).map_err(disk_error)?;
    for e in list {
        if cancelled() {
            return Err(Cancelled.into());
        }
        let mut h = [0u8; 30];
        f.seek(SeekFrom::Start(e.offset))?;
        f.read_exact(&mut h)?;
        if u32_at(&h, 0)? != 0x0403_4b50 {
            bail!("zip: bad file header");
        }
        f.seek(SeekFrom::Current(u16_at(&h, 26)? as i64 + u16_at(&h, 28)? as i64))?;
        let target = dest.join(&e.path);
        if let Some(p) = target.parent() {
            std::fs::create_dir_all(p).map_err(disk_error)?;
        }
        let file = File::options().write(true).create_new(true).open(&target).map_err(disk_error)?;
        let mut out = Crc { out: std::io::BufWriter::with_capacity(1 << 16, file), crc: crc32fast::Hasher::new() };
        let src = BufReader::with_capacity(1 << 16, (&mut f).take(e.packed));
        // One byte over the declared size is enough to notice a lie.
        let n = if e.method == 8 {
            std::io::copy(&mut flate2::bufread::DeflateDecoder::new(src).take(e.size + 1), &mut out)
        } else {
            std::io::copy(&mut src.take(e.size + 1), &mut out)
        }
        .map_err(disk_error)?;
        out.flush().map_err(disk_error)?;
        out.out.get_ref().sync_all().map_err(disk_error)?;
        if n != e.size || out.crc.finalize() != e.crc {
            bail!("zip: {} is damaged", e.path.display());
        }
    }
    Ok(())
}

/// The 32-bit ARM `libvosk.so` asks for an executable stack, and newer C libraries (glibc 2.41,
/// Debian 13) refuse to load such a library. Nothing in it runs code on the stack: the mark comes
/// from assembly files without a stack note. Clear it; returns whether it was set.
pub fn clear_exec_stack(lib: &Path) -> Result<bool> {
    const GNU_STACK: u32 = 0x6474_e551;
    const EXEC: u32 = 1;
    let mut f = File::options().read(true).write(true).open(lib)?;
    let mut h = [0u8; 64];
    f.read_exact(&mut h)?;
    // ELF, little endian, 32 or 64 bit.
    if !h.starts_with(b"\x7fELF") || !matches!(h[4], 1 | 2) || h[5] != 1 {
        bail!("engine: not a library for this device");
    }
    let wide = h[4] == 2;
    let (table, sizes, flags_at) = if wide { (u64::from_le_bytes(h[32..40].try_into()?), 54, 4) } else { (u32_at(&h, 28)? as u64, 42, 24) };
    let (entry, count) = (u16_at(&h, sizes)? as u64, u16_at(&h, sizes + 2)? as u64);
    for i in 0..count {
        let at = table + i * entry;
        let mut e = [0u8; 32];
        f.seek(SeekFrom::Start(at))?;
        f.read_exact(&mut e)?;
        let flags = u32_at(&e, flags_at)?;
        if u32_at(&e, 0)? == GNU_STACK && flags & EXEC != 0 {
            f.seek(SeekFrom::Start(at + flags_at as u64))?;
            f.write_all(&(flags & !EXEC).to_le_bytes())?;
            f.sync_all()?;
            return Ok(true);
        }
    }
    Ok(false)
}

/// Some Vosk models (the Ukrainian one) ship a `words.txt` whose ids do not match the decoding
/// graph, so a recogniser built from a grammar hears the wrong words. The language model in the
/// same archive carries both ids (graph id in, `words.txt` id out): renumber the list with it and
/// name the unknown word `[unk]`, as the other models do. Returns whether anything was changed.
pub fn align_vocabulary(model: &Path) -> Result<bool> {
    let (fst, words) = (model.join("graph/Gr.fst"), model.join("graph/words.txt"));
    if !fst.exists() || !words.exists() {
        return Ok(false);
    }
    let mut f = BufReader::with_capacity(1 << 18, File::open(&fst)?);
    let u32_ = |f: &mut BufReader<File>| -> Result<u32> {
        let mut b = [0; 4];
        f.read_exact(&mut b)?;
        Ok(u32::from_le_bytes(b))
    };
    // OpenFst header: magic, type, arc type, version, flags, properties, start, states, arcs.
    if u32_(&mut f)? != 0x7eb2_fdd6 {
        bail!("model: unknown graph format");
    }
    let text = |f: &mut BufReader<File>| -> Result<String> {
        let mut b = vec![0; u32_(f)?.min(64) as usize];
        f.read_exact(&mut b)?;
        Ok(String::from_utf8_lossy(&b).into_owned())
    };
    let (kind, arc) = (text(&mut f)?, text(&mut f)?);
    let mut h = [0u8; 40];
    f.read_exact(&mut h)?;
    let at = |i: usize| u64::from_le_bytes(h[i..i + 8].try_into().unwrap_or_default());
    let (version, flags, states, arcs) = (u32_at(&h, 0)?, u32_at(&h, 4)?, at(24), at(32));
    // Other graph types hold their own word list and are consistent.
    if kind != "const" || arc != "standard" || version != 2 || flags != 0 {
        return Ok(false);
    }
    let body = std::fs::metadata(&fst)?.len().saturating_sub(f.stream_position()?);
    if states.checked_mul(20).and_then(|s| arcs.checked_mul(16).and_then(|a| a.checked_add(s))) != Some(body) {
        bail!("model: unexpected graph size");
    }
    let list: Vec<(String, u32)> = std::fs::read_to_string(&words)?
        .lines()
        .map(|l| {
            let (w, i) = l.rsplit_once(' ').ok_or_else(|| anyhow!("model: bad word list"))?;
            Ok((w.to_owned(), i.trim().parse()?))
        })
        .collect::<Result<_>>()?;
    let n = list.len();
    if n > 5_000_000 || list.iter().any(|(_, i)| *i as usize >= n) {
        bail!("model: bad word list");
    }
    const NONE: u32 = u32::MAX;
    let mut map = vec![NONE; n];
    f.seek(SeekFrom::Current(states as i64 * 20))?;
    let mut a = [0u8; 16];
    for _ in 0..arcs {
        f.read_exact(&mut a)?;
        let (inp, out) = (u32_at(&a, 0)?, u32_at(&a, 4)?);
        // 0 is "no word" (back-off arcs).
        if out == 0 {
            continue;
        }
        match map.get_mut(out as usize) {
            Some(m) if (*m == NONE || *m == inp) && (inp as usize) < n => *m = inp,
            _ => bail!("model: inconsistent graph"),
        }
    }
    if map.iter().enumerate().all(|(i, m)| *m == NONE || *m as usize == i) && list.iter().any(|(w, _)| w == "[unk]") {
        return Ok(false);
    }
    // Symbols the language model never uses (silence, unknown, markers) keep their id when it is
    // free, else take one of the free ones: they are the same few special symbols.
    let mut used = vec![false; n];
    for m in map.iter().filter(|m| **m != NONE) {
        if std::mem::replace(&mut used[*m as usize], true) {
            bail!("model: inconsistent graph");
        }
    }
    for (i, m) in map.iter_mut().enumerate() {
        if *m == NONE && !used[i] {
            used[i] = true;
            *m = i as u32;
        }
    }
    let mut free = (0..n).filter(|i| !used[*i]).collect::<Vec<_>>().into_iter();
    for m in map.iter_mut().filter(|m| **m == NONE) {
        *m = free.next().ok_or_else(|| anyhow!("model: inconsistent graph"))? as u32;
    }
    let mut out: Vec<(u32, &str)> = list.iter().map(|(w, i)| (map[*i as usize], if w == "<UNK>" { "[unk]" } else { w.as_str() })).collect();
    out.sort_unstable();
    let tmp = words.with_extension("new");
    let mut w = std::io::BufWriter::new(File::create(&tmp).map_err(disk_error)?);
    for (i, word) in out {
        writeln!(w, "{word} {i}").map_err(disk_error)?;
    }
    w.flush().map_err(disk_error)?;
    w.get_ref().sync_all().map_err(disk_error)?;
    std::fs::rename(&tmp, &words)?;
    Ok(true)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A zip like the real ones. `(name, content, unix mode)`; deflated.
    pub fn zip(files: &[(&str, &[u8], u32)]) -> Vec<u8> {
        let (mut body, mut dir) = (vec![], vec![]);
        for (name, data, mode) in files {
            let mut e = flate2::write::DeflateEncoder::new(vec![], flate2::Compression::fast());
            e.write_all(data).unwrap();
            let packed = e.finish().unwrap();
            let offset = body.len() as u32;
            let mut common = vec![20, 0, 0, 0, 8, 0, 0, 0, 0, 0];
            common.extend(crc32fast::hash(data).to_le_bytes());
            common.extend((packed.len() as u32).to_le_bytes());
            common.extend((data.len() as u32).to_le_bytes());
            common.extend((name.len() as u16).to_le_bytes());
            common.extend([0, 0]);
            body.extend(b"PK\x03\x04");
            body.extend(&common);
            body.extend(name.as_bytes());
            body.extend(packed);
            dir.extend(b"PK\x01\x02\x14\x03");
            dir.extend(&common);
            dir.extend([0; 6]);
            dir.extend((mode << 16).to_le_bytes());
            dir.extend(offset.to_le_bytes());
            dir.extend(name.as_bytes());
        }
        let start = body.len() as u32;
        body.extend(&dir);
        body.extend(b"PK\x05\x06\0\0\0\0");
        body.extend([(files.len() as u16).to_le_bytes(), (files.len() as u16).to_le_bytes()].concat());
        body.extend((dir.len() as u32).to_le_bytes());
        body.extend(start.to_le_bytes());
        body.extend([0, 0]);
        body
    }

    const F: u32 = 0o100_644;

    fn extract(z: &[u8], max: u64) -> (tempfile::TempDir, Result<()>) {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a.zip"), z).unwrap();
        let r = unzip(&d.path().join("a.zip"), "top", &d.path().join("out"), max, &|| false);
        (d, r)
    }

    #[test]
    fn unpacks_below_the_root_only() {
        let big = vec![7u8; 300_000];
        let (d, r) = extract(&zip(&[("top/", b"", 0o040_755), ("top/a.txt", b"hi", F), ("top/sub/b.bin", &big, F)]), 1 << 20);
        r.unwrap();
        assert_eq!(std::fs::read(d.path().join("out/a.txt")).unwrap(), b"hi");
        assert_eq!(std::fs::read(d.path().join("out/sub/b.bin")).unwrap(), big);
    }

    /// Just the headers the loader reads: a code segment, then the stack entry with `flags`.
    fn elf(wide: bool, flags: u32) -> Vec<u8> {
        let (table, entry, size) = if wide { (64usize, 56usize, 54) } else { (52, 32, 42) };
        let mut b = vec![0u8; table + 2 * entry];
        b[..6].copy_from_slice(&[0x7f, b'E', b'L', b'F', if wide { 2 } else { 1 }, 1]);
        b[if wide { 32 } else { 28 }] = table as u8;
        b[size] = entry as u8;
        b[size + 2] = 2;
        let at = if wide { 4 } else { 24 };
        for (i, (kind, fl)) in [(1u32, 5u32), (0x6474_e551, flags)].into_iter().enumerate() {
            let o = table + i * entry;
            b[o..o + 4].copy_from_slice(&kind.to_le_bytes());
            b[o + at..o + at + 4].copy_from_slice(&fl.to_le_bytes());
        }
        b
    }

    #[test]
    fn clears_only_the_executable_stack_mark() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("lib.so");
        for wide in [false, true] {
            std::fs::write(&p, elf(wide, 7)).unwrap();
            assert!(clear_exec_stack(&p).unwrap());
            // Nothing else changed: the code segment keeps its execute bit.
            assert_eq!(std::fs::read(&p).unwrap(), elf(wide, 6));
            assert!(!clear_exec_stack(&p).unwrap(), "once is enough");
            assert_eq!(std::fs::read(&p).unwrap(), elf(wide, 6));
        }
        std::fs::write(&p, [b'x'; 100]).unwrap();
        assert!(clear_exec_stack(&p).is_err());
        // The real file, where it is at hand.
        if let Ok(dir) = std::env::var("ALFRED_TEST_VOSK_DIR") {
            let a = &super::super::manifest::Manifest::pinned("arm").unwrap().engine;
            unzip(&Path::new(&dir).join(format!("{}.zip", a.root)), &a.root, &d.path().join("real"), a.unpacked, &|| false).unwrap();
            let lib = d.path().join("real/libvosk.so");
            let before = std::fs::read(&lib).unwrap();
            assert!(clear_exec_stack(&lib).unwrap());
            let after = std::fs::read(&lib).unwrap();
            assert_eq!(before.len(), after.len());
            assert_eq!(before.iter().zip(&after).filter(|(x, y)| x != y).map(|(x, y)| (*x, *y)).collect::<Vec<_>>(), [(7, 6)]);
        }
    }

    #[test]
    fn refuses_hostile_archives() {
        for name in ["../evil", "top/../../evil", "/etc/evil", "top/..", "top//evil/../x", "other/evil", "top\\evil", "top/./evil", "evil"] {
            let (d, r) = extract(&zip(&[(name, b"x", F)]), 1 << 20);
            assert!(r.is_err(), "{name}");
            assert!(!d.path().join("evil").exists(), "{name}");
        }
        // A symlink, two files with one name, more data than expected.
        assert!(extract(&zip(&[("top/l", b"/etc/passwd", 0o120_777)]), 1 << 20).1.is_err());
        assert!(extract(&zip(&[("top/a", b"1", F), ("top/a", b"2", F)]), 1 << 20).1.is_err());
        assert!(extract(&zip(&[("top/a", &[0; 5000], F)]), 4999).1.is_err());
        // The declared size is a lie.
        let mut z = zip(&[("top/a", &[0; 5000], F)]);
        let dir = z.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
        z[dir + 24..dir + 28].copy_from_slice(&10u32.to_le_bytes());
        assert!(extract(&z, 1 << 20).1.is_err());
        // Cut off, or not a zip.
        let z = zip(&[("top/a", b"hello", F)]);
        assert!(extract(&z[..z.len() - 30], 1 << 20).1.is_err());
        assert!(extract(b"nope", 1 << 20).1.is_err());
    }

    /// Gr.fst with one state whose arcs are `(graph id, words.txt id)`.
    pub fn graph(arcs: &[(u32, u32)]) -> Vec<u8> {
        let mut b = 0x7eb2_fdd6u32.to_le_bytes().to_vec();
        for s in ["const", "standard"] {
            b.extend((s.len() as u32).to_le_bytes());
            b.extend(s.as_bytes());
        }
        b.extend(2u32.to_le_bytes());
        b.extend(0u32.to_le_bytes());
        for v in [0u64, 0, 1, arcs.len() as u64] {
            b.extend(v.to_le_bytes());
        }
        b.extend([0; 20]);
        for (i, o) in arcs {
            b.extend(i.to_le_bytes());
            b.extend(o.to_le_bytes());
            b.extend([0; 8]);
        }
        b
    }

    #[test]
    fn renumbers_a_mismatched_word_list() {
        let d = tempfile::tempdir().unwrap();
        let (g, w) = (d.path().join("graph/Gr.fst"), d.path().join("graph/words.txt"));
        std::fs::create_dir(d.path().join("graph")).unwrap();
        assert!(!align_vocabulary(d.path()).unwrap(), "nothing to align");
        std::fs::write(&w, "<eps> 0\n<UNK> 1\nлампа 2\nсвітло 3\n#0 4\n").unwrap();
        std::fs::write(&g, graph(&[(3, 2), (1, 3), (4, 0), (3, 2)])).unwrap();
        assert!(align_vocabulary(d.path()).unwrap());
        assert_eq!(std::fs::read_to_string(&w).unwrap(), "<eps> 0\nсвітло 1\n[unk] 2\nлампа 3\n#0 4\n");
        // Contradicting or cut-off graphs are refused.
        std::fs::write(&g, graph(&[(3, 2), (1, 2)])).unwrap();
        assert!(align_vocabulary(d.path()).is_err());
        let ok = graph(&[(3, 2)]);
        std::fs::write(&g, &ok[..ok.len() - 4]).unwrap();
        assert!(align_vocabulary(d.path()).is_err());
    }
}
