//! Resource limits for template renders (#45, docs/templates.md "Limits").
//!
//! minijinja's fuel bounds instructions, not memory: one `'x' * 10**8`, a `join` of a big list or
//! `{% set ns.l = [ns.l] %}` in a loop (nesting deep enough to overflow the stack when the value is
//! dropped) costs a single instruction. So every render here:
//!
//! - compiles the template itself and rewrites its bytecode ([`rewrite`]): `*`, `+` and `~` first
//!   pass their operands through a size check (`alfred:*` functions; templates cannot name them),
//!   raw text is emitted through the formatter, captured text (`{% set x %}…`) is size-checked,
//!   and every `ns.x = …` assignment is checked for size and nesting before it is stored;
//! - charges what it builds (strings, lists, emitted text, also inside `{% set %}` captures and
//!   macros) to a per-render budget kept in a thread-local [`Guard`];
//! - wraps the builtin filters that can grow data (`join`, `replace`, `indent`, `format`, `tojson`,
//!   `batch`, …) with a size estimate before they run, and checks every filter's result;
//! - caps `range()`, single values, list lengths, data nesting and macro recursion.
//!
//! A limit error names a hub message (`template.limit.*`) so the UI shows it translated.

use crate::i18n::Msg;
use minijinja::machinery::{Instruction, Instructions};
use minijinja::value::{Rest, ValueKind};
use minijinja::{Environment, Error, ErrorKind, Output, State, Value};
use std::cell::RefCell;
use std::fmt::{self, Write as _};

/// Limits of one render.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Longest rendered result (bytes).
    pub output: usize,
    /// Bytes a render may build in all: strings, list slots and emitted text, counted when made
    /// (also what is dropped again), so quadratic "append in a loop" patterns stop early too.
    pub memory: usize,
    /// Longest single string (bytes).
    pub value: usize,
    /// Longest list / map, and largest `range()`.
    pub items: usize,
    /// Items visited by the size / nesting checks of `ns.x = …` assignments and list copies.
    pub work: u64,
}

/// Templates from API / WebSocket / AI callers (`render_untrusted`).
pub const UNTRUSTED: Limits = Limits { output: 256 * 1024, memory: 16 << 20, value: 1 << 20, items: 100_000, work: 2_000_000 };
/// Templates in automations, scripts, scenes and dashboards (written by admins), higher but bounded.
pub const HUB: Limits = Limits { output: 256 * 1024, memory: 64 << 20, value: 4 << 20, items: 100_000, work: 8_000_000 };
/// Deepest nesting of a value stored in a namespace (lists in lists / maps / namespaces).
pub const MAX_DEPTH: usize = 64;
/// minijinja recursion limit (macro calls, `loop()` recursion, nested blocks). About five levels
/// per macro call; 150 stays far below what overflows a 1 MiB worker stack even in debug builds.
pub const RECURSION: usize = 150;
/// Bytes charged per list slot / map entry.
const SLOT: usize = 8;

/// Hook names: `:` cannot appear in a template identifier, so templates cannot call or shadow them.
const MUL: &str = "alfred:mul";
const ADD: &str = "alfred:add";
const CONCAT: &str = "alfred:concat";
const KEEP: &str = "alfred:keep";
const TEXT: &str = "alfred:text";
pub const RESERVED: &str = "alfred:";

struct Budget {
    lim: Limits,
    used: usize,
    work: u64,
    hit: Option<Msg>,
}

thread_local! {
    static BUDGET: RefCell<Option<Budget>> = const { RefCell::new(None) };
}

/// Activates `lim` for renders on this thread until dropped (restores the outer budget, if any).
pub struct Guard(Option<Budget>);

impl Guard {
    pub fn new(lim: Limits) -> Guard {
        Guard(BUDGET.with(|b| b.borrow_mut().replace(Budget { lim, used: 0, work: 0, hit: None })))
    }
    /// The limit that stopped the render, if one did.
    pub fn hit(&self) -> Option<Msg> {
        BUDGET.with(|b| b.borrow().as_ref().and_then(|b| b.hit.clone()))
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let outer = self.0.take();
        BUDGET.with(|b| *b.borrow_mut() = outer);
    }
}

fn limits() -> Option<Limits> {
    BUDGET.with(|b| b.borrow().as_ref().map(|b| b.lim))
}

/// The limit error for `msg` (remembered for the caller; English text for logs).
pub fn fail(msg: Msg) -> Error {
    let text = msg.en();
    BUDGET.with(|b| {
        if let Some(b) = b.borrow_mut().as_mut() {
            b.hit.get_or_insert(msg);
        }
    });
    Error::new(ErrorKind::InvalidOperation, text)
}

pub fn kib(key: &'static str, bytes: usize) -> Msg {
    Msg::new(key).p("kib", (bytes / 1024) as u64)
}

fn too_long(lim: &Limits) -> Error {
    fail(kib("template.limit.value", lim.value))
}

fn too_many(lim: &Limits) -> Error {
    fail(Msg::new("template.limit.items").p("n", lim.items as u64))
}

/// Charge `bytes` built by the render.
fn charge(bytes: usize) -> Result<(), Error> {
    let over = BUDGET.with(|b| {
        let mut b = b.borrow_mut();
        let b = b.as_mut()?;
        b.used = b.used.saturating_add(bytes);
        (b.used > b.lim.memory).then_some(b.lim.memory)
    });
    match over {
        Some(m) => Err(fail(kib("template.limit.memory", m))),
        None => Ok(()),
    }
}

/// Charge `n` units of checking work.
fn work(n: usize) -> Result<(), Error> {
    let over = BUDGET.with(|b| {
        let mut b = b.borrow_mut();
        let b = b.as_mut()?;
        b.work = b.work.saturating_add(n as u64);
        (b.work > b.lim.work).then_some(())
    });
    match over {
        Some(()) => Err(fail(Msg::new("template.limit.work"))),
        None => Ok(()),
    }
}

/// Rewrite compiled bytecode so sizes are checked (see the module docs). Jump targets move with
/// the inserted instructions.
pub fn rewrite<'s>(src: &Instructions<'s>) -> Instructions<'s> {
    let n = src.len() as u32;
    let extra = |i: &Instruction| match i {
        Instruction::Mul | Instruction::Add | Instruction::StringConcat | Instruction::SetAttr(_) => 3,
        Instruction::EmitRaw(_) | Instruction::EndCapture => 1,
        _ => 0,
    };
    let mut at = Vec::with_capacity(n as usize + 1);
    let mut pos = 0u32;
    for i in 0..n {
        at.push(pos);
        pos += 1 + src.get(i).map_or(0, extra);
    }
    at.push(pos);
    let to = |t: &u32| at.get(*t as usize).copied().unwrap_or(pos);
    let mut out = Instructions::new(src.name(), src.source());
    for i in 0..n {
        let Some(ins) = src.get(i) else { continue };
        let (span, line) = (src.get_span(i), src.get_line(i).unwrap_or(0).min(u16::MAX as usize) as u16);
        let check = |name, op| vec![Instruction::BuildList(Some(2)), Instruction::CallFunction(name, Some(1)), Instruction::UnpackList(2), op];
        let seq: Vec<Instruction<'s>> = match ins {
            Instruction::Mul => check(MUL, Instruction::Mul),
            Instruction::Add => check(ADD, Instruction::Add),
            Instruction::StringConcat => check(CONCAT, Instruction::StringConcat),
            Instruction::SetAttr(name) => vec![Instruction::Swap, Instruction::CallFunction(KEEP, Some(1)), Instruction::Swap, Instruction::SetAttr(name)],
            Instruction::EmitRaw(s) => vec![Instruction::LoadConst(Value::from(*s)), Instruction::Emit],
            Instruction::EndCapture => vec![Instruction::EndCapture, Instruction::CallFunction(TEXT, Some(1))],
            Instruction::Jump(t) => vec![Instruction::Jump(to(t))],
            Instruction::JumpIfFalse(t) => vec![Instruction::JumpIfFalse(to(t))],
            Instruction::JumpIfFalseOrPop(t) => vec![Instruction::JumpIfFalseOrPop(to(t))],
            Instruction::JumpIfTrueOrPop(t) => vec![Instruction::JumpIfTrueOrPop(to(t))],
            Instruction::Iterate(t) => vec![Instruction::Iterate(to(t))],
            Instruction::BuildMacro(name, t, flags) => vec![Instruction::BuildMacro(name, to(t), *flags)],
            other => vec![other.clone()],
        };
        for x in seq {
            match span {
                Some(s) => out.add_with_span(x, s),
                None => out.add_with_line(x, line),
            };
        }
    }
    out
}

/// `fmt::Write` that only counts, failing past `cap` bytes (sizes of `{value}` without building it).
struct Count {
    n: usize,
    cap: usize,
}

impl fmt::Write for Count {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.n += s.len();
        if self.n > self.cap {
            return Err(fmt::Error);
        }
        Ok(())
    }
}

impl std::io::Write for Count {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.n += b.len();
        if self.n > self.cap {
            return Err(std::io::Error::other("too large"));
        }
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Length of `{v}` (debug: `{v:#?}`), or `cap + 1` once it is longer than `cap`.
fn shown_len(v: &Value, cap: usize, debug: bool) -> usize {
    if let Some(s) = v.as_str().filter(|_| !debug) {
        return s.len();
    }
    let mut c = Count { n: 0, cap };
    let r = if debug { write!(c, "{v:#?}") } else { write!(c, "{v}") };
    if r.is_err() {
        cap + 1
    } else {
        c.n
    }
}

fn is_seq(v: &Value) -> bool {
    matches!(v.kind(), ValueKind::Seq | ValueKind::Iterable) && v.as_object().is_some()
}

/// `v` as a plain list (lazy views are copied out, so views never stack on views), at most
/// `lim.items` long; charged per slot.
fn flatten(v: Value, lim: &Limits) -> Result<Value, Error> {
    if let Some(l) = v.downcast_object_ref::<Vec<Value>>() {
        if l.len() > lim.items {
            return Err(too_many(lim));
        }
        return Ok(v);
    }
    if v.len().is_some_and(|n| n > lim.items) {
        return Err(too_many(lim));
    }
    let items: Vec<Value> = v.try_iter()?.take(lim.items + 1).collect();
    if items.len() > lim.items {
        return Err(too_many(lim));
    }
    work(items.len())?;
    charge(items.len() * SLOT)?;
    Ok(Value::from(items))
}

fn operands(pair: &Value) -> Result<(Value, Value), Error> {
    Ok((pair.get_item(&Value::from(0))?, pair.get_item(&Value::from(1))?))
}

/// Back onto the stack: `UnpackList` pushes in reverse.
fn back(a: Value, b: Value) -> Value {
    Value::from(vec![b, a])
}

fn int_of(v: &Value) -> Option<i64> {
    (v.kind() == ValueKind::Number && v.is_integer()).then(|| v.as_i64()).flatten()
}

/// `a * b`: repeated strings / lists must stay within the value / item limits.
fn mul(pair: Value) -> Result<Value, Error> {
    let (a, b) = operands(&pair)?;
    let Some(lim) = limits() else { return Ok(back(a, b)) };
    let n = |v: &Value| int_of(v).map(|n| n.max(0) as usize);
    if let Some((s, k)) = a.as_str().zip(n(&b)).or_else(|| b.as_str().zip(n(&a))) {
        let len = s.len().saturating_mul(k);
        if len > lim.value {
            return Err(too_long(&lim));
        }
        charge(len)?;
        return Ok(back(a, b));
    }
    let (seq_first, k) = match (is_seq(&a), is_seq(&b)) {
        (true, false) => (true, n(&b)),
        (false, true) => (false, n(&a)),
        _ => return Ok(back(a, b)),
    };
    let Some(k) = k else { return Ok(back(a, b)) };
    let seq = flatten(if seq_first { a.clone() } else { b.clone() }, &lim)?;
    let total = seq.len().unwrap_or(0).saturating_mul(k);
    if total > lim.items {
        return Err(too_many(&lim));
    }
    charge(total * SLOT)?;
    Ok(if seq_first { back(seq, b) } else { back(a, seq) })
}

/// `a + b`: joined strings / lists within limits; lists are flattened first so `ns.l = ns.l + [x]`
/// never builds a chain of lazy views.
fn add(pair: Value) -> Result<Value, Error> {
    let (a, b) = operands(&pair)?;
    let Some(lim) = limits() else { return Ok(back(a, b)) };
    if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
        let len = x.len() + y.len();
        if len > lim.value {
            return Err(too_long(&lim));
        }
        charge(len)?;
        return Ok(back(a, b));
    }
    if is_seq(&a) && is_seq(&b) {
        let (a, b) = (flatten(a, &lim)?, flatten(b, &lim)?);
        let total = a.len().unwrap_or(0) + b.len().unwrap_or(0);
        if total > lim.items {
            return Err(too_many(&lim));
        }
        charge(total * SLOT)?;
        return Ok(back(a, b));
    }
    Ok(back(a, b))
}

/// `a ~ b`: both sides as text, within the value limit.
fn concat(pair: Value) -> Result<Value, Error> {
    let (a, b) = operands(&pair)?;
    let Some(lim) = limits() else { return Ok(back(a, b)) };
    let len = shown_len(&a, lim.value, false).saturating_add(shown_len(&b, lim.value, false));
    if len > lim.value {
        return Err(too_long(&lim));
    }
    charge(len)?;
    Ok(back(a, b))
}

/// Captured text (`{% set x %}…{% endset %}`, `{% filter %}`): within the value limit.
fn text(v: Value) -> Result<Value, Error> {
    match limits() {
        Some(lim) if v.as_str().is_some_and(|s| s.len() > lim.value) => Err(too_long(&lim)),
        _ => Ok(v),
    }
}

/// `ns.x = v`: lazy lists are copied out (no stacked views), and the value may not nest deeper
/// than [`MAX_DEPTH`] (deep values overflow the stack when dropped or printed).
fn keep(v: Value) -> Result<Value, Error> {
    let Some(lim) = limits() else { return Ok(v) };
    let v = if is_seq(&v) { flatten(v, &lim)? } else { v };
    walk(&v, 1, &lim)?;
    Ok(v)
}

fn walk(v: &Value, depth: usize, lim: &Limits) -> Result<(), Error> {
    let Some(obj) = v.as_object() else { return Ok(()) };
    if depth > MAX_DEPTH {
        return Err(fail(Msg::new("template.limit.nesting").p("n", MAX_DEPTH as u64)));
    }
    let Some(iter) = obj.try_iter() else { return Ok(()) };
    let map = matches!(v.kind(), ValueKind::Map | ValueKind::Plain);
    let mut seen = 0usize;
    for item in iter {
        seen += 1;
        if seen > lim.items {
            return Err(too_many(lim));
        }
        let child = if map { v.get_item(&item).unwrap_or_default() } else { item };
        if child.as_object().is_some() {
            work(1)?;
            walk(&child, depth + 1, lim)?;
        }
    }
    work(seen / 16 + 1)
}

/// `{{ … }}` and raw text: charged, and written as-is (no auto-escaping in Alfred's templates).
pub fn formatter(out: &mut Output, _state: &State, v: &Value) -> Result<(), Error> {
    if let Some(s) = v.as_str() {
        charge(s.len())?;
        return out.write_str(s).map_err(|_| Error::new(ErrorKind::WriteFailure, "write failed"));
    }
    if limits().is_none() {
        return write!(out, "{v}").map_err(|_| Error::new(ErrorKind::WriteFailure, "write failed"));
    }
    struct Charged<'a, 'b>(&'a mut Output<'b>, Option<Error>);
    impl fmt::Write for Charged<'_, '_> {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            if let Err(e) = charge(s.len()) {
                self.1 = Some(e);
                return Err(fmt::Error);
            }
            self.0.write_str(s)
        }
    }
    let mut w = Charged(out, None);
    match write!(w, "{v}") {
        Ok(()) => Ok(()),
        Err(_) => Err(w.1.take().unwrap_or_else(|| Error::new(ErrorKind::WriteFailure, "write failed"))),
    }
}

/// Positional arguments of a filter / function call, and its keyword arguments.
fn split_kwargs(args: &[Value]) -> (&[Value], Option<&Value>) {
    match args.split_last() {
        Some((last, rest)) if last.is_kwargs() => (rest, Some(last)),
        _ => (args, None),
    }
}

fn arg<'a>(pos: &'a [Value], kw: Option<&'a Value>, i: usize, name: &str) -> Option<Value> {
    pos.get(i).cloned().or_else(|| kw.and_then(|k| k.get_item(&Value::from(name)).ok()).filter(|v| !v.is_undefined()))
}

fn usize_of(v: Option<Value>) -> Option<usize> {
    v.as_ref().and_then(int_of).map(|n| n.max(0) as usize)
}

/// Upper bound of what filter `name` builds from `args`, checked before it runs.
fn precheck(name: &str, args: &[Value], lim: &Limits) -> Result<(), Error> {
    let (pos, kw) = split_kwargs(args);
    let Some(v) = pos.first() else { return Ok(()) };
    let text = v.as_str();
    let long = |n: usize| if n > lim.value { Err(too_long(lim)) } else { Ok(()) };
    let many = |n: usize| if n > lim.items { Err(too_many(lim)) } else { Ok(()) };
    match name {
        "replace" => {
            if let (Some(s), Some(from), Some(to)) = (text, pos.get(1).and_then(|v| v.as_str()), pos.get(2).and_then(|v| v.as_str())) {
                let hits = if from.is_empty() { s.chars().count() + 1 } else { s.matches(from).count() };
                long(s.len().saturating_add(hits.saturating_mul(to.len())))?;
            }
        }
        "indent" => {
            let width = arg(pos, kw, 1, "width").map(|w| w.as_str().map(str::len).or_else(|| usize_of(Some(w))).unwrap_or(4)).unwrap_or(4);
            let s = shown_len(v, lim.value, false);
            let lines = text.map_or(1, |t| t.matches('\n').count() + 1);
            long(s.saturating_add(lines.saturating_mul(width)))?;
        }
        "format" => {
            let fmt = text.unwrap_or_default();
            // Every number in the format string may be a width / precision.
            let widths: usize = fmt
                .split(|c: char| !c.is_ascii_digit())
                .filter(|d| !d.is_empty())
                .map(|d| d.parse::<usize>().unwrap_or(usize::MAX))
                .fold(0, usize::saturating_add);
            let shown: usize = pos[1..].iter().map(|a| shown_len(a, lim.value, false)).fold(0, usize::saturating_add);
            long(fmt.len().saturating_add(widths).saturating_add(shown))?;
        }
        "join" => {
            if text.is_none() {
                let sep = arg(pos, kw, 1, "d").map_or(0, |s| shown_len(&s, lim.value, false));
                let mut total = 0usize;
                for (i, item) in v.try_iter()?.enumerate() {
                    many(i + 1)?;
                    total = total.saturating_add(shown_len(&item, lim.value, false)).saturating_add(sep);
                    long(total)?;
                }
            } else {
                long(text.map_or(0, str::len).saturating_mul(1 + arg(pos, kw, 1, "d").map_or(0, |s| shown_len(&s, lim.value, false))))?;
            }
        }
        "string" | "escape" | "e" => {
            let grow = if name == "string" { 1 } else { 6 };
            long(shown_len(v, lim.value, false).saturating_mul(grow))?;
        }
        "pprint" => long(shown_len(v, lim.value, true))?,
        "tojson" => {
            let indent = arg(pos, kw, 1, "indent").map(|i| usize_of(Some(i)).unwrap_or(2));
            let mut c = Count { n: 0, cap: lim.value };
            let ok = match indent {
                None => serde_json::to_writer(&mut c, v).is_ok(),
                Some(i) if i <= 64 => {
                    let spaces = " ".repeat(i);
                    let mut ser = serde_json::Serializer::with_formatter(&mut c, serde_json::ser::PrettyFormatter::with_indent(spaces.as_bytes()));
                    serde::Serialize::serialize(v, &mut ser).is_ok()
                }
                Some(_) => false,
            };
            if (!ok && c.n > lim.value) || indent.is_some_and(|i| i > 64) {
                return Err(too_long(lim));
            }
        }
        "batch" | "slice" => many(usize_of(pos.get(1).cloned()).unwrap_or(0))?,
        "split" => {
            if let Some(s) = text {
                let n = match pos.get(1).and_then(|v| v.as_str()) {
                    Some(sep) if !sep.is_empty() => s.matches(sep).count() + 1,
                    _ => s.split_whitespace().count(),
                };
                many(n)?;
            }
        }
        "lines" => many(text.map_or(0, |s| s.matches('\n').count() + 1))?,
        _ => {}
    }
    Ok(())
}

/// What a filter returned: strings within the value limit, lists copied out and within the item
/// limit; all charged.
fn postcheck(r: Value, lim: &Limits) -> Result<Value, Error> {
    if let Some(s) = r.as_str() {
        if s.len() > lim.value {
            return Err(too_long(lim));
        }
        charge(s.len())?;
        return Ok(r);
    }
    if is_seq(&r) {
        return flatten(r, lim);
    }
    if r.kind() == ValueKind::Map {
        let n = r.len().unwrap_or(0);
        if n > lim.items {
            return Err(too_many(lim));
        }
        charge(n * SLOT * 2)?;
    }
    Ok(r)
}

fn wrap_filter(env: &mut Environment<'static>, name: &'static str, native: Value) {
    env.add_filter(name, move |state: &State, args: Rest<Value>| -> Result<Value, Error> {
        let Some(lim) = limits() else { return native.call(state, &args) };
        precheck(name, &args, &lim)?;
        postcheck(native.call(state, &args)?, &lim)
    });
}

/// Register the hooks, the formatter, the checked builtin filters and `range()`, and the recursion
/// limit. Call before adding Alfred's own filters (they replace `int` / `float` / `bool`).
pub fn install(env: &mut Environment<'static>) {
    use minijinja::filters as f;
    env.set_recursion_limit(RECURSION);
    env.set_formatter(formatter);
    env.add_function(MUL, mul);
    env.add_function(ADD, add);
    env.add_function(CONCAT, concat);
    env.add_function(KEEP, keep);
    env.add_function(TEXT, text);
    macro_rules! wrap {
        ($($name:literal => $f:path),* $(,)?) => { $( wrap_filter(env, $name, Value::from_function($f)); )* };
    }
    wrap!(
        "safe" => f::safe, "escape" => f::escape, "e" => f::escape, "lower" => f::lower, "upper" => f::upper,
        "title" => f::title, "capitalize" => f::capitalize, "replace" => f::replace, "length" => f::length,
        "count" => f::length, "dictsort" => f::dictsort, "items" => f::items, "reverse" => f::reverse,
        "trim" => f::trim, "join" => f::join, "split" => f::split, "lines" => f::lines, "default" => f::default,
        "d" => f::default, "round" => f::round, "abs" => f::abs, "attr" => f::attr, "first" => f::first,
        "last" => f::last, "min" => f::min, "max" => f::max, "sort" => f::sort, "list" => f::list,
        "string" => f::string, "batch" => f::batch, "slice" => f::slice, "sum" => f::sum, "indent" => f::indent,
        "select" => f::select, "reject" => f::reject, "selectattr" => f::selectattr, "rejectattr" => f::rejectattr,
        "map" => f::map, "groupby" => f::groupby, "unique" => f::unique, "chain" => f::chain, "zip" => f::zip,
        "pprint" => f::pprint, "format" => f::format, "tojson" => f::tojson,
    );
    let range = Value::from_function(minijinja::functions::range);
    env.add_function("range", move |state: &State, args: Rest<Value>| -> Result<Value, Error> {
        if let Some(lim) = limits() {
            let n: Vec<i128> = args.iter().map(|a| int_of(a).unwrap_or(0) as i128).collect();
            let (lo, hi, step) = match n.as_slice() {
                [hi] => (0, *hi, 1),
                [lo, hi] => (*lo, *hi, 1),
                [lo, hi, step, ..] => (*lo, *hi, *step),
                [] => (0, 0, 1),
            };
            let count = if step == 0 { 0 } else { ((hi - lo) / step).max(0) };
            if count > lim.items as i128 {
                return Err(too_many(&lim));
            }
        }
        range.call(state, &args)
    });
}

/// Constant folding: minijinja evaluates operations on literals while compiling
/// (`{{ 'x' * 10**8 }}` becomes one 100 MB constant, `[0] * 10**8` a lazy list no hook sees).
/// Estimate the size of every literal-only `*`, `+` and `~` first and refuse oversized ones.
pub fn check_constants(t: &ast::Stmt, lim: &Limits) -> Result<(), Msg> {
    stmt(t, lim)
}

use minijinja::machinery::ast;

/// Upper bound of a literal-only expression's value.
#[derive(Clone, Copy)]
enum Est {
    Num,
    Text(u128),
    List { items: u128, bytes: u128 },
}

impl Est {
    fn bytes(self) -> u128 {
        match self {
            Est::Num => 24,
            Est::Text(n) => n,
            Est::List { bytes, .. } => bytes,
        }
    }
}

fn stmts(v: &[ast::Stmt], lim: &Limits) -> Result<(), Msg> {
    v.iter().try_for_each(|s| stmt(s, lim))
}

fn exprs<'a>(v: impl IntoIterator<Item = &'a ast::Expr<'a>>, lim: &Limits) -> Result<(), Msg> {
    v.into_iter().try_for_each(|e| est(e, lim).map(drop))
}

fn call_args(v: &[ast::CallArg], lim: &Limits) -> Result<(), Msg> {
    v.iter().try_for_each(|a| match a {
        ast::CallArg::Pos(e) | ast::CallArg::Kwarg(_, e) | ast::CallArg::PosSplat(e) | ast::CallArg::KwargSplat(e) => est(e, lim).map(drop),
    })
}

fn stmt(s: &ast::Stmt, lim: &Limits) -> Result<(), Msg> {
    use ast::Stmt as S;
    match s {
        S::Template(t) => stmts(&t.children, lim),
        S::EmitExpr(e) => exprs([&e.expr], lim),
        S::ForLoop(f) => {
            exprs([&f.target, &f.iter].into_iter().chain(f.filter_expr.as_ref()), lim)?;
            stmts(&f.body, lim)?;
            stmts(&f.else_body, lim)
        }
        S::IfCond(i) => {
            exprs([&i.expr], lim)?;
            stmts(&i.true_body, lim)?;
            stmts(&i.false_body, lim)
        }
        S::WithBlock(w) => {
            exprs(w.assignments.iter().flat_map(|(a, b)| [a, b]), lim)?;
            stmts(&w.body, lim)
        }
        S::Set(x) => exprs([&x.target, &x.expr], lim),
        S::SetBlock(x) => {
            exprs([&x.target].into_iter().chain(x.filter.as_ref()), lim)?;
            stmts(&x.body, lim)
        }
        S::AutoEscape(x) => {
            exprs([&x.enabled], lim)?;
            stmts(&x.body, lim)
        }
        S::FilterBlock(x) => {
            exprs([&x.filter], lim)?;
            stmts(&x.body, lim)
        }
        S::Block(b) => stmts(&b.body, lim),
        S::Import(x) => exprs([&x.expr, &x.name], lim),
        S::FromImport(x) => exprs([&x.expr].into_iter().chain(x.names.iter().flat_map(|(a, b)| std::iter::once(a).chain(b.as_ref()))), lim),
        S::Extends(x) => exprs([&x.name], lim),
        S::Include(x) => exprs([&x.name], lim),
        S::Macro(m) => {
            exprs(m.args.iter().chain(&m.defaults), lim)?;
            stmts(&m.body, lim)
        }
        S::CallBlock(c) => {
            exprs([&c.call.expr], lim)?;
            call_args(&c.call.args, lim)?;
            exprs(c.macro_decl.args.iter().chain(&c.macro_decl.defaults), lim)?;
            stmts(&c.macro_decl.body, lim)
        }
        S::Do(d) => {
            exprs([&d.call.expr], lim)?;
            call_args(&d.call.args, lim)
        }
        // Raw text, `continue` / `break` (feature-gated variants).
        _ => Ok(()),
    }
}

/// Checks every literal-only operation under `e`; `Some` when `e` itself is literal-only.
fn est(e: &ast::Expr, lim: &Limits) -> Result<Option<Est>, Msg> {
    use ast::{BinOpKind as B, Expr as E};
    let r = match e {
        E::Const(c) => Some(match c.value.kind() {
            ValueKind::Number | ValueKind::Bool | ValueKind::None | ValueKind::Undefined => Est::Num,
            ValueKind::String => Est::Text(c.value.as_str().map_or(0, str::len) as u128),
            _ => Est::List { items: c.value.len().unwrap_or(0) as u128, bytes: shown_len(&c.value, lim.value, false) as u128 },
        }),
        E::List(l) => {
            let mut all = Some((0u128, 2u128));
            for i in &l.items {
                let x = est(i, lim)?;
                all = all.zip(x).filter(|_| matches!(i, E::Const(_))).map(|((n, b), x)| (n + 1, b + x.bytes() + 2));
            }
            all.map(|(items, bytes)| Est::List { items, bytes })
        }
        E::Map(m) => {
            exprs(m.keys.iter().chain(&m.values), lim)?;
            None
        }
        E::UnaryOp(u) => est(&u.expr, lim)?.filter(|x| matches!(x, Est::Num)),
        E::BinOp(b) => {
            let (l, r) = (est(&b.left, lim)?, est(&b.right, lim)?);
            let (Some(l), Some(r)) = (l, r) else { return Ok(None) };
            let times = |n: &ast::Expr| n.as_const().and_then(|v| int_of(&v)).map_or(0, |n| n.max(0) as u128);
            let out = match (b.op, l, r) {
                (B::Add, Est::Text(a), Est::Text(c)) => Est::Text(a + c),
                (B::Add, Est::List { items: a, bytes: x }, Est::List { items: c, bytes: y }) => Est::List { items: a + c, bytes: x + y },
                (B::Mul, Est::Text(a), Est::Num) => Est::Text(a.saturating_mul(times(&b.right))),
                (B::Mul, Est::Num, Est::Text(a)) => Est::Text(a.saturating_mul(times(&b.left))),
                (B::Mul, Est::List { items, bytes }, Est::Num) => {
                    let k = times(&b.right);
                    Est::List { items: items.saturating_mul(k), bytes: bytes.saturating_mul(k) }
                }
                (B::Mul, Est::Num, Est::List { items, bytes }) => {
                    let k = times(&b.left);
                    Est::List { items: items.saturating_mul(k), bytes: bytes.saturating_mul(k) }
                }
                (B::Concat, l, r) => Est::Text(l.bytes() + r.bytes()),
                (B::ScAnd | B::ScOr, l, r) => {
                    if l.bytes() >= r.bytes() {
                        l
                    } else {
                        r
                    }
                }
                (B::Sub | B::Div | B::FloorDiv | B::Rem | B::Pow | B::Add | B::Mul, Est::Num, Est::Num) => Est::Num,
                (B::Eq | B::Ne | B::Lt | B::Lte | B::Gt | B::Gte | B::In, _, _) => Est::Num,
                _ => return Ok(None),
            };
            match out {
                Est::Text(n) if n > lim.value as u128 => return Err(kib("template.limit.value", lim.value)),
                Est::List { items, .. } if items > lim.items as u128 => return Err(Msg::new("template.limit.items").p("n", lim.items as u64)),
                _ => {}
            }
            Some(out)
        }
        E::Compare(c) => {
            let mut all = est(&c.expr, lim)?.is_some();
            for o in &c.ops {
                all &= est(&o.expr, lim)?.is_some();
            }
            all.then_some(Est::Num)
        }
        E::Var(_) => None,
        E::Slice(s) => {
            exprs([&s.expr].into_iter().chain(s.start.as_ref()).chain(s.stop.as_ref()).chain(s.step.as_ref()), lim)?;
            None
        }
        E::IfExpr(i) => {
            exprs([&i.test_expr, &i.true_expr].into_iter().chain(i.false_expr.as_ref()), lim)?;
            None
        }
        E::Filter(f) => {
            exprs(f.expr.as_ref(), lim)?;
            call_args(&f.args, lim)?;
            None
        }
        E::Test(t) => {
            exprs([&t.expr], lim)?;
            call_args(&t.args, lim)?;
            None
        }
        E::GetAttr(g) => {
            exprs([&g.expr], lim)?;
            None
        }
        E::GetItem(g) => {
            exprs([&g.expr, &g.subscript_expr], lim)?;
            None
        }
        E::Call(c) => {
            exprs([&c.expr], lim)?;
            call_args(&c.args, lim)?;
            None
        }
    };
    Ok(r)
}
