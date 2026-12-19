//! The helper against a fake libvosk built with the system C compiler.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

fn dir(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("voice-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("model/am")).unwrap();
    std::fs::write(d.join("model/am/final.mdl"), "x").unwrap();
    std::fs::write(d.join("model/vocab.txt"), "turn\non\noff\nthe\nlamp\nувімкни\nлюстру\n").unwrap();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_vosk.c");
    let ok = Command::new("cc").args(["-shared", "-fPIC", "-o"]).arg(d.join("libvosk.so")).arg(src).status().unwrap();
    assert!(ok.success());
    d
}

fn start(d: &Path, lib: &str, model: &str) -> Child {
    Command::new(env!("CARGO_BIN_EXE_alfred-voice")).arg(d.join(lib)).arg(d.join(model)).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap()
}

fn send(c: &mut Child, kind: u8, id: u32, payload: &[u8]) {
    let mut f = (payload.len() as u32 + 5).to_le_bytes().to_vec();
    f.push(kind);
    f.extend_from_slice(&id.to_le_bytes());
    f.extend_from_slice(payload);
    c.stdin.as_mut().unwrap().write_all(&f).unwrap();
}

fn recv(c: &mut Child) -> (u8, u32, String) {
    let o = c.stdout.as_mut().unwrap();
    let mut h = [0u8; 9];
    o.read_exact(&mut h).unwrap();
    let mut b = vec![0; u32::from_le_bytes([h[0], h[1], h[2], h[3]]) as usize - 5];
    o.read_exact(&mut b).unwrap();
    (h[4], u32::from_le_bytes([h[5], h[6], h[7], h[8]]), String::from_utf8(b).unwrap())
}

fn say(t: &str) -> Vec<u8> {
    format!("\u{1}\u{1}SAY {t}\u{1}\u{1}").into_bytes()
}

#[test]
fn recognises_within_the_grammar() {
    let d = dir("ok");
    let mut c = start(&d, "libvosk.so", "model");
    // The library printed to stdout while loading; the protocol is not disturbed.
    assert_eq!(recv(&mut c), (0x80, 0, String::new()));
    send(&mut c, 2, 7, "turn\nsonos\nлюстру\nторшер".as_bytes());
    assert_eq!(recv(&mut c), (0x82, 7, "sonos\nторшер".into()));
    send(&mut c, 1, 8, "turn on the lamp\nувімкни люстру\n[unk]".as_bytes());
    assert_eq!(recv(&mut c), (0x81, 8, String::new()));
    // Two sessions interleaved.
    let (a, b) = (say("turn on the lamp"), say("увімкни люстру зараз"));
    send(&mut c, 3, 1, b"");
    send(&mut c, 3, 2, b"");
    send(&mut c, 4, 1, &a[..10]);
    send(&mut c, 4, 2, &b);
    send(&mut c, 4, 1, &a[10..]);
    send(&mut c, 5, 1, b"");
    send(&mut c, 5, 2, b"");
    let r = recv(&mut c);
    assert!(r.0 == 0x85 && r.1 == 1 && r.2.contains("\"text\":\"turn on the lamp\""), "{r:?}");
    let r = recv(&mut c);
    assert!(r.1 == 2 && r.2.contains("\"text\":\"увімкни люстру [unk]\""), "{r:?}");
    // A reused recogniser starts clean, and follows a new grammar without a reload.
    send(&mut c, 1, 9, "turn off".as_bytes());
    recv(&mut c);
    send(&mut c, 3, 3, b"");
    send(&mut c, 4, 3, &say("turn on"));
    send(&mut c, 5, 3, b"");
    assert!(recv(&mut c).2.contains("\"text\":\"turn [unk]\""));
    send(&mut c, 3, 4, b"");
    send(&mut c, 5, 4, b"");
    assert!(recv(&mut c).2.contains("\"text\":\"\""));
    // Finishing a session that never started still answers.
    send(&mut c, 5, 99, b"");
    assert_eq!(recv(&mut c), (0x85, 99, String::new()));
    // Closing the pipe ends the process.
    drop(c.stdin.take());
    assert!(c.wait().unwrap().success());
}

#[test]
fn says_why_it_cannot_start() {
    let d = dir("bad");
    let mut c = start(&d, "nope.so", "model");
    let r = recv(&mut c);
    assert!(r.0 == 0x8f && r.2.starts_with("library: "), "{r:?}");
    assert_eq!(c.wait().unwrap().code(), Some(3));
    let mut c = start(&d, "libvosk.so", "missing");
    assert_eq!(recv(&mut c), (0x8f, 0, "model: cannot be loaded".into()));
    assert_eq!(c.wait().unwrap().code(), Some(4));
    // A broken frame length ends it instead of allocating.
    let mut c = start(&d, "libvosk.so", "model");
    recv(&mut c);
    c.stdin.as_mut().unwrap().write_all(&[0xff; 9]).unwrap();
    assert!(c.wait().unwrap().success());
}
