//! `alfred-voice <libvosk.so> <model dir> [<libatomic stand-in>]`: speech recognition for the hub.
//!
//! The hub is a static binary and cannot load `libvosk.so`, so it starts this small dynamically
//! linked program and talks to it over stdin / stdout. No network, no files written.
//!
//! Frame: `u32 length` (of what follows), `u8 kind`, `u32 id`, payload; little endian, UTF-8 text.
//!
//! | in | payload | answer |
//! |---|---|---|
//! | 1 GRAMMAR | phrases, one per line | 0x81 |
//! | 2 UNKNOWN | words, one per line | 0x82: the ones the model does not know |
//! | 3 START | – (`id` = session) | – |
//! | 4 AUDIO | 16 kHz mono s16le | – |
//! | 5 FINISH | – | 0x85: Vosk result JSON documents, separated by 0x1e |
//! | 6 CANCEL | – | – |
//!
//! 0x80 is sent once the model is loaded, 0x8f before exiting on an error. End of input ends it.

use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::FromRawFd;

const GRAMMAR: u8 = 1;
const UNKNOWN: u8 = 2;
const START: u8 = 3;
const AUDIO: u8 = 4;
const FINISH: u8 = 5;
const CANCEL: u8 = 6;
const READY: u8 = 0x80;
const FATAL: u8 = 0x8f;
const MAX_FRAME: usize = 8 << 20;
const RATE: f32 = 16000.0;
/// Sessions at once (satellites + browser); more are ignored and answer with an empty result.
const MAX_SESSIONS: usize = 4;

type Ptr = *mut c_void;

/// The part of the Vosk C API (0.3.45) used here.
struct Vosk {
    model_new: unsafe extern "C" fn(*const c_char) -> Ptr,
    find_word: unsafe extern "C" fn(Ptr, *const c_char) -> c_int,
    rec_new: unsafe extern "C" fn(Ptr, f32, *const c_char) -> Ptr,
    rec_free: unsafe extern "C" fn(Ptr),
    rec_reset: unsafe extern "C" fn(Ptr),
    set_words: unsafe extern "C" fn(Ptr, c_int),
    accept: unsafe extern "C" fn(Ptr, *const c_char, c_int) -> c_int,
    result: unsafe extern "C" fn(Ptr) -> *const c_char,
    final_result: unsafe extern "C" fn(Ptr) -> *const c_char,
    set_log_level: unsafe extern "C" fn(c_int),
}

fn dl_error() -> String {
    // SAFETY: dlerror returns null or a NUL-terminated string valid until the next dl call.
    unsafe {
        let e = libc::dlerror();
        if e.is_null() {
            "unknown error".into()
        } else {
            CStr::from_ptr(e).to_string_lossy().into_owned()
        }
    }
}

fn open(path: &str, flags: c_int) -> Result<Ptr, String> {
    let c = CString::new(path).map_err(|_| "bad path".to_owned())?;
    // SAFETY: loading the library the hub verified against its pinned checksum.
    let h = unsafe { libc::dlopen(c.as_ptr(), flags) };
    if h.is_null() {
        Err(dl_error())
    } else {
        Ok(h)
    }
}

impl Vosk {
    fn load(lib: &str, atomic: Option<&str>) -> Result<Vosk, String> {
        // The system's own libatomic if there is one, else the stand-in with the same soname.
        if let Some(a) = atomic {
            if open("libatomic.so.1", libc::RTLD_NOW | libc::RTLD_GLOBAL).is_err() {
                open(a, libc::RTLD_NOW | libc::RTLD_GLOBAL)?;
            }
        }
        let h = open(lib, libc::RTLD_NOW | libc::RTLD_LOCAL)?;
        macro_rules! sym {
            ($name:literal) => {{
                // SAFETY: the name is NUL-terminated and the types match vosk_api.h 0.3.45.
                let p = unsafe { libc::dlsym(h, concat!($name, "\0").as_ptr().cast()) };
                if p.is_null() {
                    return Err(format!("{} is missing", $name));
                }
                unsafe { std::mem::transmute_copy(&p) }
            }};
        }
        Ok(Vosk {
            model_new: sym!("vosk_model_new"),
            find_word: sym!("vosk_model_find_word"),
            rec_new: sym!("vosk_recognizer_new_grm"),
            rec_free: sym!("vosk_recognizer_free"),
            rec_reset: sym!("vosk_recognizer_reset"),
            set_words: sym!("vosk_recognizer_set_words"),
            accept: sym!("vosk_recognizer_accept_waveform"),
            result: sym!("vosk_recognizer_result"),
            final_result: sym!("vosk_recognizer_final_result"),
            set_log_level: sym!("vosk_set_log_level"),
        })
    }
}

/// `["a","b"]` from one phrase per line.
fn phrases_json(lines: &str) -> CString {
    let mut s = String::with_capacity(lines.len() + 16);
    s.push('[');
    for (i, l) in lines.lines().filter(|l| !l.is_empty()).enumerate() {
        s.push_str(if i > 0 { ",\"" } else { "\"" });
        s.extend(l.chars().filter(|c| !c.is_control() && !matches!(c, '"' | '\\')));
        s.push('"');
    }
    s.push(']');
    CString::new(s).unwrap_or_default()
}

struct Session {
    rec: Ptr,
    /// Grammar it was built for.
    generation: u32,
    text: Vec<u8>,
}

struct Server {
    vosk: Vosk,
    model: Ptr,
    grammar: CString,
    generation: u32,
    /// A recogniser of the current grammar, ready for the next session: building one takes a
    /// while with a large grammar.
    idle: Option<Ptr>,
    sessions: HashMap<u32, Session>,
    out: File,
}

impl Server {
    fn send(&mut self, kind: u8, id: u32, payload: &[u8]) -> io::Result<()> {
        let mut f = Vec::with_capacity(payload.len() + 9);
        f.extend_from_slice(&(payload.len() as u32 + 5).to_le_bytes());
        f.push(kind);
        f.extend_from_slice(&id.to_le_bytes());
        f.extend_from_slice(payload);
        self.out.write_all(&f)
    }

    fn build(&self) -> Option<Ptr> {
        // SAFETY: the model outlives every recogniser; the grammar is a valid C string.
        let r = unsafe { (self.vosk.rec_new)(self.model, RATE, self.grammar.as_ptr()) };
        if r.is_null() {
            return None;
        }
        // Word confidences are only in the result with words on.
        unsafe { (self.vosk.set_words)(r, 1) };
        Some(r)
    }

    /// Keep the recogniser for the next session, or free it.
    fn retire(&mut self, s: Session) {
        // SAFETY: `s.rec` came from `build` and is owned by this session alone.
        unsafe {
            if s.generation == self.generation && self.idle.is_none() {
                (self.vosk.rec_reset)(s.rec);
                self.idle = Some(s.rec);
            } else {
                (self.vosk.rec_free)(s.rec);
            }
        }
    }

    fn frame(&mut self, kind: u8, id: u32, payload: &[u8]) -> io::Result<()> {
        match kind {
            GRAMMAR => {
                self.grammar = phrases_json(&String::from_utf8_lossy(payload));
                self.generation += 1;
                if let Some(r) = self.idle.take() {
                    unsafe { (self.vosk.rec_free)(r) };
                }
                self.idle = self.build();
                self.send(0x80 | GRAMMAR, id, b"")
            }
            UNKNOWN => {
                let text = String::from_utf8_lossy(payload).into_owned();
                let unknown: Vec<&str> = text
                    .lines()
                    // SAFETY: valid C string; -1 = not in the model's vocabulary.
                    .filter(|w| CString::new(*w).map_or(true, |c| unsafe { (self.vosk.find_word)(self.model, c.as_ptr()) } < 0))
                    .collect();
                self.send(0x80 | UNKNOWN, id, unknown.join("\n").as_bytes())
            }
            START => {
                if self.sessions.len() < MAX_SESSIONS && !self.sessions.contains_key(&id) {
                    if let Some(rec) = self.idle.take().or_else(|| self.build()) {
                        self.sessions.insert(id, Session { rec, generation: self.generation, text: vec![] });
                    }
                }
                Ok(())
            }
            AUDIO => {
                if let Some(s) = self.sessions.get_mut(&id) {
                    let n = payload.len() & !1;
                    // SAFETY: `n` bytes of `payload`; the result string is copied before the next call.
                    unsafe {
                        if (self.vosk.accept)(s.rec, payload.as_ptr().cast(), n as c_int) == 1 {
                            s.text.extend_from_slice(CStr::from_ptr((self.vosk.result)(s.rec)).to_bytes());
                            s.text.push(0x1e);
                        }
                    }
                }
                Ok(())
            }
            FINISH => {
                let mut text = vec![];
                if let Some(mut s) = self.sessions.remove(&id) {
                    // SAFETY: as above.
                    s.text.extend_from_slice(unsafe { CStr::from_ptr((self.vosk.final_result)(s.rec)) }.to_bytes());
                    text = std::mem::take(&mut s.text);
                    self.retire(s);
                }
                self.send(0x80 | FINISH, id, &text)
            }
            CANCEL => {
                if let Some(s) = self.sessions.remove(&id) {
                    self.retire(s);
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

fn read_frame(r: &mut impl Read, buf: &mut Vec<u8>) -> io::Result<(u8, u32)> {
    let mut h = [0u8; 9];
    r.read_exact(&mut h)?;
    let len = u32::from_le_bytes([h[0], h[1], h[2], h[3]]) as usize;
    if !(5..=MAX_FRAME).contains(&len) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "bad frame"));
    }
    buf.resize(len - 5, 0);
    r.read_exact(buf)?;
    Ok((h[4], u32::from_le_bytes([h[5], h[6], h[7], h[8]])))
}

/// Out of memory: this process goes before the hub. Hub gone: this process goes too.
#[cfg(target_os = "linux")]
fn be_expendable() {
    let _ = std::fs::write("/proc/self/oom_score_adj", "900");
    // SAFETY: plain prctl with constant arguments.
    unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) };
}

#[cfg(not(target_os = "linux"))]
fn be_expendable() {}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--check") {
        println!("alfred-voice 1");
        return;
    }
    let (Some(lib), Some(model)) = (args.first(), args.get(1)) else {
        eprintln!("usage: alfred-voice <libvosk.so> <model dir> [<libatomic stand-in>] (started by the Alfred hub)");
        std::process::exit(2);
    };
    be_expendable();
    // The protocol keeps the real stdout; anything the library prints goes to stderr.
    // SAFETY: duplicating and replacing this process's own descriptors before any other thread.
    let mut out = unsafe {
        let fd = libc::dup(1);
        libc::dup2(2, 1);
        File::from_raw_fd(fd)
    };
    let mut die = |code: i32, what: String| -> ! {
        let mut f = (what.len() as u32 + 5).to_le_bytes().to_vec();
        f.push(FATAL);
        f.extend_from_slice(&[0; 4]);
        f.extend_from_slice(what.as_bytes());
        let _ = out.write_all(&f);
        std::process::exit(code);
    };
    let vosk = match Vosk::load(lib, args.get(2).map(String::as_str)) {
        Ok(v) => v,
        Err(e) => die(3, format!("library: {e}")),
    };
    // SAFETY: valid C string; the model is checked for null and never freed (it lives as long as we do).
    let model = unsafe {
        (vosk.set_log_level)(-1);
        (vosk.model_new)(CString::new(model.as_str()).unwrap_or_default().as_ptr())
    };
    if model.is_null() {
        die(4, "model: cannot be loaded".into());
    }
    let grammar = phrases_json("[unk]");
    let mut s = Server { vosk, model, grammar, generation: 0, idle: None, sessions: HashMap::new(), out };
    let mut stdin = io::stdin().lock();
    let mut buf = vec![];
    let mut run = || -> io::Result<()> {
        s.send(READY, 0, b"")?;
        loop {
            let (kind, id) = read_frame(&mut stdin, &mut buf)?;
            s.frame(kind, id, &buf)?;
        }
    };
    // End of input: the hub closed the pipe or is gone.
    let _ = run();
}
