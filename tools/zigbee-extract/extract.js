#!/usr/bin/env node
// Build-time extractor: loads every device definition from the published
// zigbee-herdsman-converters (MIT) npm package and serialises it as data
// (fingerprints, exposes, converter names, modernExtend calls + args, Tuya
// datapoint tables, configure ops recorded against a mock device).
//
// Never runs on the hub. No network, no device contact.
//
// Usage: node extract.js --zhc <path/to/node_modules/zigbee-herdsman-converters> --out defs.json
"use strict";

const fs = require("node:fs");
const path = require("node:path");

const argv = process.argv.slice(2);
const arg = (k, d) => {
    const i = argv.indexOf(k);
    return i >= 0 ? argv[i + 1] : d;
};
const ZHC = path.resolve(arg("--zhc", "node_modules/zigbee-herdsman-converters"));
const OUT = arg("--out", "defs.json");
const DIST = path.join(ZHC, "dist");
const pkg = JSON.parse(fs.readFileSync(path.join(ZHC, "package.json"), "utf8"));

// Silence the library logger.
try {
    require(path.join(DIST, "lib/logger")).setLogger({ debug() {}, info() {}, warning() {}, error() {} });
} catch {}

const TAG = Symbol("zhcExtend");
const VC_TAG = Symbol("zhcValueConverter");

// ---------------------------------------------------------------- module walk
const libDir = path.join(DIST, "lib");
const libMods = fs
    .readdirSync(libDir)
    .filter((f) => f.endsWith(".js"))
    .sort()
    .map((f) => ({ name: `lib/${f.slice(0, -3)}`, mod: require(path.join(libDir, f)) }));
const convMods = ["fromZigbee", "toZigbee"].map((n) => ({ name: `converters/${n}`, mod: require(path.join(DIST, "converters", n)) }));
const utils = require(path.join(DIST, "lib/utils"));
utils.sleep = async () => {};

// Shape signature of an extend object: detects vendor wrappers that mutate
// the base block's object (added converters/exposes) instead of aliasing it.
const sigOf = (o) =>
    Object.keys(o)
        .sort()
        .map((k) => `${k}:${Array.isArray(o[k]) ? o[k].length : typeof o[k]}`)
        .join(",");
const isClass = (f) => /^class[\s{]/.test(Function.prototype.toString.call(f));

// Wrap every exported function (depth 2) of lib/* so that returned modernExtend
// objects carry {name, args}. Outermost wrapper wins (it tags last).
function wrapFn(orig, name) {
    if (typeof orig !== "function" || isClass(orig) || orig.__zhcWrapped) return orig;
    const wrapped = function (...args) {
        if (new.target) return Reflect.construct(orig, args, new.target);
        const r = orig.apply(this, args);
        const tag = (o) => {
            // Keep the inner tag: a vendor extend that just returns a base
            // extend's object is an alias of that base block.
            if (o && typeof o === "object" && o.isModernExtend) o[TAG] = { name, args, sig: sigOf(o), inner: o[TAG] ?? null };
        };
        if (Array.isArray(r)) r.forEach(tag);
        else tag(r);
        return r;
    };
    Object.assign(wrapped, orig);
    wrapped.__zhcWrapped = true;
    return wrapped;
}
for (const { name, mod } of libMods) {
    if (name === "lib/utils" || name === "lib/logger" || name === "lib/exposes" || name === "lib/store") continue;
    for (const k of Object.keys(mod)) {
        const v = mod[k];
        const short = name.slice(4);
        try {
            if (typeof v === "function") mod[k] = wrapFn(v, short === "modernExtend" ? `m.${k}` : `${short}.${k}`);
            else if (v && typeof v === "object" && !Array.isArray(v)) {
                for (const k2 of Object.keys(v)) {
                    if (typeof v[k2] === "function") v[k2] = wrapFn(v[k2], `${short}.${k}.${k2}`);
                }
            }
        } catch {}
    }
}

// Tuya value-converter factories: tag results, and remember the source text of
// the closures they produce so named converters built from them are recognised.
const tuya = require(path.join(DIST, "lib/tuya"));
const factorySrc = new Map(); // fnSource -> factory
for (const k of Object.keys(tuya.valueConverterBasic)) {
    const f = tuya.valueConverterBasic[k];
    for (const a of [[{ a: 1 }], [0, 1, 0, 10], [10, 0, 100], [16, 10], [1], [], [[{ value: 1 }]]]) {
        try {
            const r = f(...a);
            if (r && typeof r === "object") {
                for (const fn of [r.from, r.to]) if (typeof fn === "function") factorySrc.set(fn.toString(), k);
            }
        } catch {}
    }
    tuya.valueConverterBasic[k] = function (...args) {
        const r = f.apply(this, args);
        if (r && typeof r === "object") r[VC_TAG] = { factory: k, args: ser(args, 2) };
        return r;
    };
}

// Named converters: identity map object -> "module:path".
const convName = new Map();
const isConverter = (o) =>
    o && typeof o === "object" && ((typeof o.convert === "function" && o.cluster) || (Array.isArray(o.key) && (o.convertSet || o.convertGet)));
function indexConverters(name, obj, prefix, depth) {
    for (const k of Object.keys(obj)) {
        let v;
        try {
            v = obj[k];
        } catch {
            continue;
        }
        const p = prefix ? `${prefix}.${k}` : k;
        if (isConverter(v)) {
            if (!convName.has(v)) convName.set(v, `${name}:${p}`);
        } else if (v && typeof v === "object" && !Array.isArray(v) && depth < 2) indexConverters(name, v, p, depth + 1);
    }
}
for (const m of [...convMods, ...libMods]) indexConverters(m.name, m.mod, "", 0);
const vcName = new Map();
for (const [k, v] of Object.entries(tuya.valueConverter)) if (v && typeof v === "object") vcName.set(v, k);

// ---------------------------------------------------------------- serialise
// Fingerprint predicates (`(manufacturerName) => ...`) are evaluated per
// fingerprint of the current definition and stored as a lookup table.
let CUR_MANUF = [];
const FP_PRED = /^\s*(async\s*)?\(?\s*(manufacturerName|manufacturer|manuf)\s*\)?\s*=>/;
const isFpPred = (f) => typeof f === "function" && FP_PRED.test(f.toString());
function evalFpPred(f) {
    const t = {};
    for (const m of CUR_MANUF) {
        try {
            t[m] = ser(f(m), 2);
        } catch {
            return { $fn: f.name || "anonymous" };
        }
    }
    return { $byManufacturer: t };
}
function ser(v, depth = 6, seen = new Set()) {
    if (v === null || v === undefined) return v ?? null;
    if (isFpPred(v) && CUR_MANUF.length) return evalFpPred(v);
    if (typeof v === "function") return { $fn: v.name || "anonymous" };
    if (typeof v === "bigint") return v.toString();
    if (typeof v !== "object") return v;
    if (Buffer.isBuffer(v)) return { $buf: v.toString("hex") };
    if (seen.has(v) || depth <= 0) return { $ref: true };
    seen.add(v);
    if (convName.has(v)) return { $conv: convName.get(v) };
    if (Array.isArray(v)) return v.map((x) => ser(x, depth - 1, seen));
    const o = {};
    for (const k of Object.keys(v)) o[k] = ser(v[k], depth - 1, seen);
    return o;
}
const hasFn = (v, seen = new Set()) => {
    if (isFpPred(v) && CUR_MANUF.length) return false;
    if (typeof v === "function") return true;
    if (!v || typeof v !== "object" || seen.has(v)) return false;
    seen.add(v);
    if (convName.has(v)) return false;
    return Object.values(v).some((x) => hasFn(x, seen));
};

// ---------------------------------------------------------------- configure
const DATA_OPS = new Set(["bind", "unbind", "configureReporting", "read", "write", "command", "readReportingConfig", "addToGroup", "save", "getEndpoint"]);
const PLAIN_FIELDS = new Set([
    "ID", "deviceIeeeAddress", "ieeeAddr", "networkAddress", "modelID", "manufacturerName", "manufacturerID", "powerSource",
    "type", "softwareBuildID", "dateCode", "endpoints", "meta", "then", "toJSON", "constructor", "inputClusters",
    "outputClusters", "clusters", "configuredReportings", "binds", "interviewCompleted", "customClusters", "profileID", "deviceID",
    "applicationVersion", "hardwareVersion", "stackVersion", "zclVersion", "isDummyDevice", "skipDefaultResponse", "linkquality",
]);
async function analyseConfigure(fn, def, prepared) {
    const ops = [];
    const unknown = new Set();
    const mkEp = (id, deviceRef) =>
        new Proxy(
            {
                ID: id,
                deviceIeeeAddress: "0x00124b0000000001",
                clusters: {},
                inputClusters: [],
                outputClusters: [],
                configuredReportings: [],
                binds: [],
                meta: {},
                bind: async (c) => ops.push({ op: "bind", ep: id, cluster: c }),
                unbind: async (c) => ops.push({ op: "unbind", ep: id, cluster: c }),
                configureReporting: async (c, items) => ops.push({ op: "configureReporting", ep: id, cluster: c, items: ser(items, 3) }),
                read: async (c, a, o) => (ops.push({ op: "read", ep: id, cluster: c, attrs: ser(a, 2), manuf: o?.manufacturerCode }), {}),
                write: async (c, p, o) => ops.push({ op: "write", ep: id, cluster: c, payload: ser(p, 3), manuf: o?.manufacturerCode }),
                command: async (c, cmd, p) => (ops.push({ op: "command", ep: id, cluster: c, cmd, payload: ser(p, 3) }), {}),
                readReportingConfig: async (c) => (ops.push({ op: "readReportingConfig", ep: id, cluster: c }), {}),
                addToGroup: async (g) => ops.push({ op: "addToGroup", ep: id, group: g?.ID ?? g }),
                save: () => {},
                getDevice: () => deviceRef,
                getClusterAttributeValue: () => undefined,
                supportsInputCluster: () => true,
                supportsOutputCluster: () => true,
                getInputClusters: () => [],
                getOutputClusters: () => [],
                saveClusterAttributeKeyValue: () => {},
            },
            {
                get(t, p) {
                    if (typeof p === "string" && !(p in t) && !PLAIN_FIELDS.has(p)) unknown.add(`endpoint.${p}`);
                    return t[p];
                },
            },
        );
    const fp = (def.fingerprint ?? [])[0] ?? {};
    const eps = new Map();
    const devObj = {
        ieeeAddr: "0x00124b0000000001",
        networkAddress: 0x1234,
        modelID: (def.zigbeeModel ?? [])[0] ?? fp.modelID ?? def.model,
        manufacturerName: fp.manufacturerName ?? "",
        manufacturerID: 0,
        powerSource: "Mains (single phase)",
        type: "Router",
        softwareBuildID: "1.0.0",
        interviewCompleted: true,
        meta: {},
        customClusters: {},
        save: () => {},
    };
    const device = new Proxy(devObj, {
        get(t, p) {
            if (p === "endpoints") return [...eps.values()].length ? [...eps.values()] : [getEp(1)];
            if (p === "getEndpoint") return getEp;
            if (typeof p === "string" && !(p in t) && !PLAIN_FIELDS.has(p)) unknown.add(`device.${p}`);
            return t[p];
        },
        set(t, p, v) {
            ops.push({ op: "set", field: String(p), value: ser(v, 1) });
            t[p] = v;
            return true;
        },
    });
    function getEp(id) {
        if (!eps.has(id)) eps.set(id, mkEp(id, device));
        return eps.get(id);
    }
    const coord = mkEp(1, null);
    let error = null;
    try {
        await Promise.race([
            Promise.resolve(fn(device, coord, prepared)),
            new Promise((_, rej) => setTimeout(() => rej(new Error("timeout")), 500).unref()),
        ]);
    } catch (e) {
        error = String(e?.message ?? e).slice(0, 160);
    }
    const nonData = ops.filter((o) => o.op === "set" && !["powerSource", "type"].includes(o.field));
    return {
        ok: !error && unknown.size === 0 && nonData.length === 0,
        error,
        unknown: [...unknown],
        ops,
    };
}

// ---------------------------------------------------------------- per definition
const index = require(path.join(DIST, "index.js"));
const funcName = (f) => {
    if (typeof f !== "function") return null;
    for (const { name, mod } of libMods) {
        for (const k of Object.keys(mod)) {
            if (mod[k] === f) return `${name.slice(4)}.${k}`;
            const v = mod[k];
            if (v && typeof v === "object" && !Array.isArray(v)) for (const k2 of Object.keys(v)) if (v[k2] === f) return `${name.slice(4)}.${k}.${k2}`;
        }
    }
    return null;
};
const trivialSrc = (f) => {
    const s = f.toString();
    return s.length <= 90 && !/meta\.|await|publish|globalStore|state\b|device\./.test(s);
};
// Hash of all function sources inside an inline object: equal hashes across
// definitions = a file-local helper reused by several devices.
function srcHash(o) {
    const parts = [];
    const walk = (v, depth, seen) => {
        if (typeof v === "function") parts.push(v.toString());
        else if (v && typeof v === "object" && depth > 0 && !seen.has(v)) {
            seen.add(v);
            if (convName.has(v)) parts.push(convName.get(v));
            else for (const k of Object.keys(v).sort()) walk(v[k], depth - 1, seen);
        }
    };
    walk(o, 4, new Set());
    return require("node:crypto").createHash("sha1").update(parts.join("\u0000")).digest("hex").slice(0, 12);
}
function innerBase(t) {
    let cur = t.inner;
    let last = null;
    while (cur) {
        if (cur.sig !== t.sig) return null; // outer wrapper changed the object
        if (cur.name.startsWith("m.")) last = { name: cur.name, args: ser(cur.args, 5), fnArgs: hasFn(cur.args) };
        cur = cur.inner;
    }
    return last;
}
function convRef(c) {
    if (convName.has(c)) return { name: convName.get(c), cluster: c.cluster ?? null };
    return { inline: true, cluster: c?.cluster ?? null, key: c?.key ?? null, type: c?.type ?? null, src: srcHash(c) };
}
function analyseDatapoints(dps) {
    return (dps ?? []).map((d) => {
        const [dp, key, conv, opts] = d;
        let kind;
        let name = null;
        if (!conv) kind = "none";
        else if (conv[VC_TAG]) {
            kind = "basic";
            name = conv[VC_TAG].factory;
        } else if (vcName.has(conv)) {
            name = vcName.get(conv);
            const srcs = [conv.from, conv.to].filter((f) => typeof f === "function").map((f) => f.toString());
            kind = srcs.length && srcs.every((s) => factorySrc.has(s)) ? "named-basic" : "named";
        } else {
            const fns = [conv.from, conv.to].filter((f) => typeof f === "function");
            kind = fns.every(trivialSrc) ? "inline-trivial" : "inline";
        }
        return { dp, key, kind, name, opts: opts ? ser(opts, 2) : undefined };
    });
}

async function main() {
    const devDir = path.join(DIST, "devices");
    const files = fs.readdirSync(devDir).filter((f) => f.endsWith(".js") && f !== "index.js").sort();
    const out = [];
    for (const f of files) {
        let defs;
        try {
            defs = require(path.join(devDir, f)).definitions ?? require(path.join(devDir, f)).default;
        } catch (e) {
            console.error(`load ${f}: ${e.message}`);
            continue;
        }
        if (!Array.isArray(defs)) continue;
        for (let i = 0; i < defs.length; i++) {
            const d = defs[i];
            CUR_MANUF = [
                ...new Set(
                    [...(d.fingerprint ?? []), ...(d.whiteLabel ?? []).flatMap((w) => w.fingerprint ?? [])]
                        .map((f) => f?.manufacturerName)
                        .filter(Boolean),
                ),
            ];
            const rec = {
                id: `${f.slice(0, -3)}#${i}`,
                file: f.slice(0, -3),
                vendor: d.vendor,
                model: d.model,
                description: d.description,
                zigbeeModel: d.zigbeeModel ?? [],
                fingerprint: ser(d.fingerprint ?? [], 3),
                whiteLabel: (d.whiteLabel ?? []).map((w) => ({ vendor: w.vendor, model: w.model, fingerprint: ser(w.fingerprint, 3) })),
                ota: !!d.ota,
                legacy: {
                    fromZigbee: (d.fromZigbee ?? []).map(convRef),
                    toZigbee: (d.toZigbee ?? []).map(convRef),
                },
                extend: (d.extend ?? []).map((x) =>
                    x && x[TAG]
                        ? {
                              name: x[TAG].name,
                              args: ser(x[TAG].args, 5),
                              fnArgs: hasFn(x[TAG].args),
                              // innermost base (lib/modernExtend) block this extend merely returns, if any
                              via: innerBase(x[TAG]),
                              shape: Object.keys(x).filter((k) => k !== "isModernExtend"),
                          }
                        : { name: null, inline: true, keys: Object.keys(x ?? {}), src: srcHash(x) },
                ),
                rawExposes: d.exposes === undefined ? "none" : typeof d.exposes === "function" ? "function" : "static",
                onEvent: [d.onEvent].flat().filter(Boolean).map((fn) => funcName(fn) ?? "inline"),
                configure: null,
                metaKeys: Object.keys(d.meta ?? {}),
                tuyaDatapoints: d.meta?.tuyaDatapoints ? analyseDatapoints(d.meta.tuyaDatapoints) : null,
                options: [],
                exposes: null,
            };
            let prepared = null;
            try {
                prepared = index.prepareDefinition(d);
                const ex = typeof prepared.exposes === "function" ? prepared.exposes({ isDummyDevice: true }, {}) : prepared.exposes;
                rec.exposes = JSON.parse(JSON.stringify(ex));
                rec.dynamicExposes = typeof prepared.exposes === "function";
                rec.options = (prepared.options ?? []).map((o) => o.name);
            } catch (e) {
                rec.prepareError = String(e?.message ?? e).slice(0, 160);
            }
            if (typeof d.configure === "function") {
                const name = funcName(d.configure);
                rec.configure = { name, ...(await analyseConfigure(d.configure, d, prepared)) };
            }
            out.push(rec);
        }
    }
    const meta = {
        package: "zigbee-herdsman-converters",
        version: pkg.version,
        herdsman: pkg.dependencies?.["zigbee-herdsman"],
        node: process.version,
        definitions: out.length,
    };
    fs.writeFileSync(OUT, JSON.stringify({ meta, definitions: out }));
    console.error(`wrote ${out.length} definitions from ${pkg.name}@${pkg.version} -> ${OUT}`);
}
main().then(
    () => process.exit(0),
    (e) => {
        console.error(e);
        process.exit(1);
    },
);
