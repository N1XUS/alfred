#!/usr/bin/env node
// Classifies the definitions dumped by extract.js and prints coverage tables.
//
// Usage: node report.js defs.json [--summary summary.json] [--models M1,M2,...]
//
// Categories (worst component wins):
//   a  generic ZCL: only standard converters from converters/{fromZigbee,toZigbee}
//      (+ configure that records only bind/reporting/read/write/command ops)
//   b  modernExtend-only from base lib/modernExtend blocks (or vendor extends that
//      are pure aliases of one), no function-valued args
//   c  Tuya datapoint tables / Tuya DP extends whose value converters are
//      basic factories (raw, scale, divideBy, lookup, ...) or trivial inline
//   d1 needs a *named* vendor block/converter (finite library, portable as Rust quirk)
//   d2 needs per-definition custom JS (inline converters, inline extends,
//      function args, inline onEvent, dynamic exposes, complex configure)
"use strict";

const fs = require("node:fs");
const argv = process.argv.slice(2);
const arg = (k, d) => {
    const i = argv.indexOf(k);
    return i >= 0 ? argv[i + 1] : d;
};
const { meta, definitions: D } = JSON.parse(fs.readFileSync(argv[0], "utf8"));
const USER_MODELS = arg("--models", "SNZB-02P,MCCGQ11LM,RTCGQ11LM,324131092621,LED1545G12,TS011F_plug_1").split(",");

const TUYA_DATA_EXT = new Set([
    "tuyaBase", "dpEnumLookup", "dpBinary", "dpNumeric", "dpTemperature", "dpHumidity", "dpBattery", "dpBatteryState",
    "dpTemperatureUnit", "dpContact", "dpAction", "dpIlluminance", "dpGas", "dpOnOff", "dpPowerOnBehavior", "dpChildLock",
    "dpBacklightMode", "tuyaMagicPacket",
].map((n) => `tuya.modernExtend.${n}`));
const TUYA_ENGINE = new Set(["lib/tuya:fz.datapoints", "lib/tuya:tz.datapoints"]);
const TUYA_DATA_DP = new Set(["basic", "named-basic", "inline-trivial", "none"]);

const pct = (n, d) => (d ? ((100 * n) / d).toFixed(1) : "0.0");
const inc = (m, k, n = 1) => m.set(k, (m.get(k) ?? 0) + n);
const top = (m, n = 1e9) => [...m.entries()].sort((a, b) => b[1] - a[1]).slice(0, n);

// Inline converters/extends whose function sources recur in >= 2 definitions
// are file-local helpers (a finite set, portable like named vendor blocks).
const srcUse = new Map();
const srcLabel = new Map();
for (const d of D) {
    const xs = [...d.legacy.fromZigbee, ...d.legacy.toZigbee, ...d.extend].filter((x) => x.inline && x.src);
    for (const x of xs) {
        const what = x.cluster ?? (Array.isArray(x.key) ? x.key.slice(0, 2).join("+") : null) ?? x.keys?.filter((k) => k !== "isModernExtend").join("+");
        if (!srcLabel.has(x.src)) srcLabel.set(x.src, `local:${d.file}:${what}:${x.src.slice(0, 6)}`);
    }
    new Set(xs.map((x) => x.src)).forEach((h) => srcUse.set(h, (srcUse.get(h) ?? 0) + 1));
}
const localBlock = (x) => (x.src && srcUse.get(x.src) >= 2 ? srcLabel.get(x.src) : null);

function classify(d) {
    const custom = [];
    const vendor = new Set();
    const base = new Set();
    let tuya = false;
    for (const c of [...d.legacy.fromZigbee, ...d.legacy.toZigbee]) {
        if (!c.name) localBlock(c) ? vendor.add(localBlock(c)) : custom.push("inline converter");
        else if (TUYA_ENGINE.has(c.name)) tuya = true;
        else if (c.name.startsWith("converters/")) base.add(`conv:${c.name.split(":")[1]}`);
        else vendor.add(c.name.replace(/^lib\//, ""));
    }
    for (const x of d.extend) {
        if (!x.name) localBlock(x) ? vendor.add(localBlock(x)) : custom.push("inline extend (one-off)");
        else if (x.name.startsWith("m.")) (x.fnArgs ? custom.push(`fn arg: ${x.name}`) : base.add(x.name));
        else if (x.via && !x.via.fnArgs) base.add(x.via.name);
        else if (TUYA_DATA_EXT.has(x.name) && !x.fnArgs) tuya = true;
        else if (x.fnArgs) custom.push(`fn arg: ${x.name}`);
        else vendor.add(x.name);
    }
    for (const p of d.tuyaDatapoints ?? []) {
        tuya = true;
        if (TUYA_DATA_DP.has(p.kind)) continue;
        if (p.kind === "named") vendor.add(`tuya.valueConverter.${p.name}`);
        else custom.push("inline DP converter");
    }
    if (d.configure && !d.configure.ok) custom.push("complex configure");
    for (const e of d.onEvent) (e === "inline" ? custom.push("inline onEvent") : vendor.add(e));
    if (d.rawExposes === "function") custom.push("function exposes");
    let cat;
    if (custom.length) cat = "d2";
    else if (vendor.size) cat = "d1";
    else if (tuya) cat = "c";
    else if ([...base].some((b) => b.startsWith("m."))) cat = "b";
    else cat = "a";
    return { cat, custom: [...new Set(custom)], vendor: [...vendor], base: [...base], tuya };
}

const VENDORS = [
    ["IKEA", (d) => /^IKEA/i.test(d.vendor)],
    ["Philips/Signify", (d) => /^(Philips|Signify)/i.test(d.vendor)],
    ["Aqara/Xiaomi", (d) => /^(Aqara|Xiaomi|LUMI)/i.test(d.vendor)],
    ["Tuya (vendor=Tuya)", (d) => /^Tuya$/i.test(d.vendor)],
    ["Tuya platform (_TZ*/_TYZB* fp, any vendor)", (d) => tuyaFp(d)],
    ["Sonoff", (d) => /SONOFF/i.test(d.vendor)],
    ["Innr", (d) => /^Innr/i.test(d.vendor)],
    ["Ledvance/Osram", (d) => /^(LEDVANCE|OSRAM)/i.test(d.vendor)],
    ["Bosch", (d) => /^Bosch/i.test(d.vendor)],
    ["Danfoss", (d) => /^Danfoss/i.test(d.vendor)],
    ["Schneider", (d) => /Schneider/i.test(d.vendor)],
    ["Heiman", (d) => /^HEIMAN/i.test(d.vendor)],
    ["Moes", (d) => /^Moes/i.test(d.vendor)],
];
function tuyaFp(d) {
    const fps = [...(d.fingerprint ?? []), ...d.whiteLabel.flatMap((w) => w.fingerprint ?? [])];
    return fps.some((f) => /^_T(Z|YZB|YST)/.test(f?.manufacturerName ?? "")) || d.zigbeeModel.some((z) => /^TS0|^TS1/.test(z));
}

function flatExposes(ex) {
    const out = [];
    const walk = (e) => {
        if (!e) return;
        out.push(e);
        (e.features ?? []).forEach(walk);
    };
    (ex ?? []).forEach(walk);
    return out;
}
function deviceType(d) {
    const ex = d.exposes ?? [];
    const types = new Set(ex.map((e) => e.type));
    const names = new Set(flatExposes(ex).map((e) => e.name));
    if (types.has("light")) return "light";
    if (types.has("cover")) return "cover";
    if (types.has("climate")) return "climate/TRV/thermostat";
    if (types.has("lock")) return "lock";
    if (types.has("fan")) return "fan";
    if (types.has("switch")) return names.has("power") || names.has("energy") ? "plug/switch w/ metering" : "switch/relay";
    if (names.has("action")) return "remote/button";
    for (const [n, t] of [
        ["smoke", "smoke/CO/gas"], ["carbon_monoxide", "smoke/CO/gas"], ["gas", "smoke/CO/gas"], ["water_leak", "water leak"],
        ["contact", "contact"], ["occupancy", "motion/presence"], ["presence", "motion/presence"],
        ["temperature", "temp/humidity/air"], ["humidity", "temp/humidity/air"], ["co2", "temp/humidity/air"], ["pm25", "temp/humidity/air"],
        ["power", "energy meter"], ["energy", "energy meter"], ["vibration", "vibration"], ["alarm", "siren/alarm"],
    ]) if (names.has(n)) return t;
    return "other";
}

// ---------------------------------------------------------------- run
const rows = D.map((d) => ({ d, ...classify(d), type: deviceType(d), weight: 1 + d.whiteLabel.length }));
const N = rows.length;
const cats = ["a", "b", "c", "d1", "d2"];
const catCount = (rs) => Object.fromEntries(cats.map((c) => [c, rs.filter((r) => r.cat === c).length]));
const portable = (r) => ["a", "b", "c"].includes(r.cat);

const L = [];
const p = (s = "") => L.push(s);
p(`# ${meta.package}@${meta.version} (herdsman ${meta.herdsman}), ${N} definitions, ${rows.reduce((a, r) => a + r.weight, 0)} incl. white-labels`);
p();
p("## Overall");
const cc = catCount(rows);
p("| cat | defs | % | weighted % (1+whiteLabels) |");
p("|---|---|---|---|");
const W = rows.reduce((a, r) => a + r.weight, 0);
for (const c of cats) {
    const w = rows.filter((r) => r.cat === c).reduce((a, r) => a + r.weight, 0);
    p(`| ${c} | ${cc[c]} | ${pct(cc[c], N)} | ${pct(w, W)} |`);
}
const abc = cc.a + cc.b + cc.c;
p(`| a+b+c | ${abc} | ${pct(abc, N)} | |`);

// greedy: port named vendor blocks one at a time (d1 only)
const d1 = rows.filter((r) => r.cat === "d1");
const chosen = new Set();
const curve = [];
const remaining = new Set(d1);
for (let step = 1; step <= 60 && remaining.size; step++) {
    const gain = new Map();
    for (const r of remaining) {
        const miss = r.vendor.filter((v) => !chosen.has(v));
        // credit each missing block with 1/|missing| of the def
        for (const v of miss) inc(gain, v, 1 / miss.length);
    }
    const [best] = top(gain, 1);
    if (!best) break;
    chosen.add(best[0]);
    for (const r of [...remaining]) if (r.vendor.every((v) => chosen.has(v))) remaining.delete(r);
    curve.push({ step, block: best[0], unlocked: d1.length - remaining.size, coverage: pct(abc + d1.length - remaining.size, N) });
}
p();
p("## Greedy: port named vendor blocks as Rust quirks (d1 -> portable)");
p("| # blocks | last block added | d1 unlocked | total coverage % |");
p("|---|---|---|---|");
for (const c of curve.filter((c) => [1, 2, 3, 5, 10, 15, 20, 30, 40, 50, 60].includes(c.step))) p(`| ${c.step} | ${c.block} | ${c.unlocked}/${d1.length} | ${c.coverage} |`);
p();
p(`Top 30 blocks in greedy order: ${curve.slice(0, 30).map((c) => c.block).join(", ")}`);
const vend = new Map();
d1.forEach((r) => r.vendor.forEach((v) => inc(vend, v)));
p(`Distinct named vendor blocks needed by d1: ${vend.size}`);

p();
p("## d2 reasons (definitions may have several)");
const reasons = new Map();
rows.filter((r) => r.cat === "d2").forEach((r) => r.custom.forEach((c) => inc(reasons, c.startsWith("fn arg") ? "fn-valued extend arg" : c)));
p("| reason | defs |");
p("|---|---|");
for (const [k, v] of top(reasons)) p(`| ${k} | ${v} |`);
const fnArg = new Map();
rows.forEach((r) => r.custom.filter((c) => c.startsWith("fn arg")).forEach((c) => inc(fnArg, c.slice(8))));
p(`fn-arg extends: ${top(fnArg, 10).map(([k, v]) => `${k} ${v}`).join(", ")}`);

p();
const TOPK = 20;
const topK = new Set(curve.slice(0, TOPK).map((c) => c.block));
const withTopK = (rs) => rs.filter((r) => portable(r) || (r.cat === "d1" && r.vendor.every((v) => topK.has(v)))).length;
p("## Vendors");
p(`| vendor | defs | a | b | c | d1 | d2 | a+b+c % | +top${TOPK} blocks % | +all d1 % |`);
p("|---|---|---|---|---|---|---|---|---|---|");
const vendorSummary = {};
for (const [name, f] of VENDORS) {
    const rs = rows.filter((r) => f(r.d));
    const k = catCount(rs);
    vendorSummary[name] = { defs: rs.length, ...k };
    p(`| ${name} | ${rs.length} | ${k.a} | ${k.b} | ${k.c} | ${k.d1} | ${k.d2} | ${pct(k.a + k.b + k.c, rs.length)} | ${pct(withTopK(rs), rs.length)} | ${pct(k.a + k.b + k.c + k.d1, rs.length)} |`);
}

p();
p("## Vendor blocks needed per vendor group (d1 only)");
p("| vendor | d1 defs | distinct blocks | top blocks (defs) |");
p("|---|---|---|---|");
for (const [name, f] of VENDORS) {
    const rs = rows.filter((r) => r.cat === "d1" && f(r.d));
    const m = new Map();
    rs.forEach((r) => r.vendor.forEach((v) => inc(m, v)));
    p(`| ${name} | ${rs.length} | ${m.size} | ${top(m, 6).map(([k, v]) => `${k} (${v})`).join(", ")} |`);
}

p();
p("## Device types (by exposes)");
p(`| type | defs | a+b+c % | +top${TOPK} blocks % | +all d1 % |`);
p("|---|---|---|---|---|");
const byType = new Map();
rows.forEach((r) => (byType.get(r.type) ?? byType.set(r.type, []).get(r.type)).push(r));
const typeSummary = {};
for (const [t, rs] of [...byType.entries()].sort((a, b) => b[1].length - a[1].length)) {
    const k = catCount(rs);
    typeSummary[t] = { defs: rs.length, ...k };
    p(`| ${t} | ${rs.length} | ${pct(k.a + k.b + k.c, rs.length)} | ${pct(withTopK(rs), rs.length)} | ${pct(k.a + k.b + k.c + k.d1, rs.length)} |`);
}

p();
p("## User devices");
p("| model | vendor | def | cat | base blocks | vendor blocks | custom |");
p("|---|---|---|---|---|---|---|");
const userSummary = {};
for (const m of USER_MODELS) {
    const r = rows.find((r) => r.d.model === m);
    if (!r) {
        p(`| ${m} | — | missing | | | | |`);
        continue;
    }
    userSummary[m] = { id: r.d.id, cat: r.cat, vendor: r.vendor, custom: r.custom };
    p(`| ${m} | ${r.d.vendor} | ${r.d.id} | ${r.cat} | ${r.base.join(", ")} | ${r.vendor.join(", ")} | ${r.custom.join(", ")} |`);
}

const mUsed = new Map();
rows.forEach((r) => r.base.filter((b) => b.startsWith("m.")).forEach((b) => inc(mUsed, b)));
const convUsed = new Map();
rows.forEach((r) => r.base.filter((b) => b.startsWith("conv:")).forEach((b) => inc(convUsed, b)));
p();
p(`Distinct base modernExtend blocks used anywhere: ${mUsed.size}; distinct generic legacy converters used: ${convUsed.size}`);
p();
p("## Base blocks used by a+b+c (definitions using each)");
const baseUse = new Map();
rows.filter(portable).forEach((r) => r.base.forEach((b) => inc(baseUse, b)));
const baseAll = new Map();
rows.forEach((r) => r.base.forEach((b) => inc(baseAll, b)));
p("| block | portable defs | all defs |");
p("|---|---|---|");
for (const [k, v] of top(baseUse, 70)) p(`| ${k} | ${v} | ${baseAll.get(k)} |`);

p();
p("## ZCL clusters touched by a+b+c (converter clusters, extend cluster args, configure ops)");
const clusters = new Map();
for (const r of rows.filter(portable)) {
    const cs = new Set();
    [...r.d.legacy.fromZigbee, ...r.d.legacy.toZigbee].forEach((c) => c.cluster && cs.add(c.cluster));
    r.d.extend.forEach((x) => {
        const a = (x.via?.args ?? x.args)?.[0];
        if (a && typeof a === "object" && typeof a.cluster === "string") cs.add(a.cluster);
    });
    (r.d.configure?.ops ?? []).forEach((o) => typeof o.cluster === "string" && cs.add(o.cluster));
    cs.forEach((c) => inc(clusters, c));
}
p(top(clusters, 80).map(([k, v]) => `${k} ${v}`).join(", "));

p();
p("## Tuya datapoints");
const dpk = new Map();
rows.forEach((r) => (r.d.tuyaDatapoints ?? []).forEach((x) => inc(dpk, x.kind)));
p(top(dpk).map(([k, v]) => `${k} ${v}`).join(", "));
const dpBasic = new Map();
rows.forEach((r) => (r.d.tuyaDatapoints ?? []).filter((x) => x.kind === "basic").forEach((x) => inc(dpBasic, x.name)));
p(`basic factories: ${top(dpBasic).map(([k, v]) => `${k} ${v}`).join(", ")}`);
p(`defs with DP tables: ${rows.filter((r) => r.d.tuyaDatapoints).length}; of those cat c: ${rows.filter((r) => r.d.tuyaDatapoints && r.cat === "c").length}`);

p();
p("## Misc");
p(`ota: ${rows.filter((r) => r.d.ota).length}; configure fns: ${rows.filter((r) => r.d.configure).length} (data-only ops: ${rows.filter((r) => r.d.configure?.ok).length}); dynamic exposes after prepare: ${rows.filter((r) => r.d.dynamicExposes).length}; legacy fz/tz users: ${rows.filter((r) => r.d.legacy.fromZigbee.length + r.d.legacy.toZigbee.length).length}; extend users: ${rows.filter((r) => r.d.extend.length).length}`);

console.log(L.join("\n"));

const out = arg("--summary");
if (out) {
    fs.writeFileSync(
        out,
        `${JSON.stringify(
            {
                meta,
                overall: { definitions: N, ...cc, abc, abcPct: +pct(abc, N) },
                greedyVendorBlocks: curve.slice(0, 60),
                d2Reasons: Object.fromEntries(top(reasons)),
                vendors: vendorSummary,
                deviceTypes: typeSummary,
                userDevices: userSummary,
                baseBlocks: Object.fromEntries(top(baseAll)),
                clusters: Object.fromEntries(top(clusters)),
            },
            null,
            1,
        )}\n`,
    );
}
