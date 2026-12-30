import assert from "node:assert/strict";
import { test } from "node:test";
import { BOARDS, chipId, firmwareFor, fitsBoard } from "./boards.ts";
import { frame, Frames, hostOf, networks, texts, wifiCommand } from "./improv.ts";
import { recognise, type Registers } from "./recognise.ts";

/** An ESP32-S3 whose I²C wires lead to `chips` (address → registers), as real chips see them. */
function board(sda: number, scl: number, chips: Record<number, Record<number, number>>, resetPin?: number): Registers {
  const base = 0x60004000;
  let low = 0; // pins this side pulls low
  let out = 0;
  let theirs = 1; // the chip's hand on SDA
  let [d, c] = [1, 1];
  let bits: number[] | null = null;
  let at = 0;
  let reg = -1;
  let mode: "address" | "register" | "write" | "read" | "off" = "off";
  let sending = 0;
  const awake = () => resetPin === undefined || !(low & (1 << resetPin)) || !!(out & (1 << resetPin));
  const level = (pin: number) => (low & (1 << pin) ? 0 : 1);
  const step = () => {
    const [nd, nc] = [level(sda), level(scl)];
    if (c && nc && d !== nd) {
      // start / stop
      bits = nd ? null : [];
      mode = nd ? "off" : "address";
      theirs = 1;
    } else if (bits && !c && nc) {
      if (bits.length < 8) bits.push(mode === "read" ? 0 : nd);
      else bits.push(-1); // acknowledge clock
    } else if (bits && c && !nc) {
      if (bits.length === 9) {
        bits = [];
        theirs = mode === "read" ? (sending >> 7) & 1 : 1;
      } else if (bits.length === 8 && mode !== "read") {
        const byte = bits.reduce((a, b) => (a << 1) | b, 0);
        if (mode === "address") {
          at = byte >> 1;
          const there = awake() && at in chips;
          mode = !there ? "off" : byte & 1 ? "read" : "register";
          sending = chips[at]?.[reg] ?? 0xff;
          theirs = there ? 0 : 1;
        } else if (mode === "register") {
          reg = byte;
          mode = "write";
          theirs = 0;
        }
      } else if (mode === "read") theirs = bits.length < 8 ? (sending >> (7 - bits.length)) & 1 : 1;
    }
    [d, c] = [nd, nc];
  };
  return {
    readReg: (a) => {
      assert.equal(a, base + 0x3c);
      const v = (level(sda) & theirs ? 1 << sda : 0) | (level(scl) ? 1 << scl : 0);
      return Promise.resolve(v >>> 0);
    },
    writeReg: (a, v) => {
      if (a === base + 0x24) low |= v;
      else if (a === base + 0x28) low &= ~v;
      else if (a === base + 0x08) out |= v;
      else if (a === base + 0x0c) out &= ~v;
      else assert.ok((a >= base + 0x554 && a < base + 0x620) || (a >= 0x60009004 && a < 0x60009100), a.toString(16));
      step();
      return Promise.resolve();
    },
  };
}

const MB = 1024 * 1024;
const REAL = { 0x38: { 0xa3: 0x64 }, 0x18: { 0xfd: 0x83, 0xfe: 0x11 } };

test("recognises the panel by its touch and sound chips", async () => {
  assert.equal((await recognise(board(16, 15, REAL, 18), "esp32s3", 16 * MB))?.id, "es3c28p");
  // Another touch chip, no sound chip, other wires, too little memory, another ESP32: not that board.
  assert.equal(await recognise(board(16, 15, { ...REAL, 0x38: { 0xa3: 0x36 } }, 18), "esp32s3", 16 * MB), null);
  assert.equal(await recognise(board(16, 15, { 0x38: REAL[0x38] }, 18), "esp32s3", 16 * MB), null);
  assert.equal(await recognise(board(8, 9, REAL), "esp32s3", 16 * MB), null);
  assert.equal(await recognise(board(16, 15, REAL, 18), "esp32s3", 8 * MB), null);
  assert.equal(await recognise(board(16, 15, REAL, 18), "esp32c3", 16 * MB), null);
});

test("picks firmware by board, language and chip", () => {
  const f = (chip: string) => ({ version: "1", chip, size: 1 });
  const all = { "es3c28p-en": f("esp32s3"), "es3c28p-uk": f("esp32s3"), esp32s3: f("esp32s3"), "ideaspark-oled-096": f("esp32") };
  const [panel, oled] = BOARDS;
  assert.equal(firmwareFor(panel, "esp32s3", "uk", all), "es3c28p-uk");
  assert.equal(firmwareFor(panel, "esp32s3", "ja", all), "es3c28p-en");
  assert.equal(firmwareFor(oled, "esp32", "uk", all), "ideaspark-oled-096");
  assert.equal(firmwareFor(null, "esp32s3", "uk", all), "esp32s3");
  assert.equal(firmwareFor(null, "esp32c6", "uk", all), undefined);
  assert.equal(chipId("ESP32-S3"), "esp32s3");
});

test("takes only a full copy of the same kind of board", () => {
  const copy = new Uint8Array(4 * MB).fill(0xff);
  assert.equal(fitsBoard(copy, "esp32s3", 4 * MB), false);
  copy.set([0xe9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 9, 0]);
  assert.equal(fitsBoard(copy, "esp32s3", 4 * MB), true);
  assert.equal(fitsBoard(copy, "esp32c3", 4 * MB), false);
  assert.equal(fitsBoard(copy, "esp32s3", 16 * MB), false);
  assert.equal(fitsBoard(copy, "esp32", 4 * MB), false);
  copy.set([0xe9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0x1000);
  assert.equal(fitsBoard(copy, "esp32", 4 * MB), true);
});

test("finds Improv frames between log lines", () => {
  const log = new TextEncoder().encode("[I][wifi:42]: IMPIMPROVE\r\n");
  const one = frame(4, [4, 0]);
  const broken = frame(1, [2]);
  broken[9] = 9;
  const f = new Frames();
  const got = [log, one.slice(0, 5), one.slice(5), broken, log, frame(1, [4])].flatMap((b) => f.push(b));
  assert.deepEqual(got.map((g) => [g.type, [...g.data]]), [[4, [4, 0]], [1, [4]]]);
});

test("reads and writes Improv texts", () => {
  assert.deepEqual(texts(Uint8Array.from([4, 8, 3, 97, 98, 99, 3, 45, 52, 48])), { command: 4, texts: ["abc", "-40"] });
  // Lengths are bytes, not letters.
  assert.deepEqual([...wifiCommand("дім", "x")].slice(7, 20), [3, 11, 1, 9, 6, 0xd0, 0xb4, 0xd1, 0x96, 0xd0, 0xbc, 1, 120]);
  assert.deepEqual(networks([["b", "-70", "YES"], ["a", "-40", "NO"], ["b", "-50", "YES"], ["", "-1", "YES"]]), [
    { name: "a", signal: -40, secured: false },
    { name: "b", signal: -50, secured: true },
  ]);
  assert.deepEqual([hostOf("http://192.168.1.5/"), hostOf("http://0.0.0.0/"), hostOf(undefined)], ["192.168.1.5", null, null]);
});
