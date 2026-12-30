// A board on this computer's USB: look at it, copy its memory, write it. Espressif's loader (esptool-js) is
// loaded only when a board is chosen.
import type { ESPLoader, Transport } from "esptool-js";
import { chipId, type Board } from "./boards.ts";
import { Improv } from "./improv.ts";
import { recognise } from "./recognise.ts";

/** Copied and checked piece by piece. */
const PIECE = 256 * 1024;
/** Espressif's own USB socket; others go through a separate chip. */
const NATIVE_VENDOR = 0x303a;
/** Chips whose firmware listens only on that socket. */
const NATIVE_ONLY = ["esp32s3", "esp32c3", "esp32c6"];
/** How long a board may take from restart to its first answer. */
const START = 25_000;

const pause = (ms: number) => new Promise((r) => setTimeout(r, ms));

export interface Seen {
  chip: string;
  chipName: string;
  flash: number;
  mac: string;
  board: Board | null;
  /** Plugged into the socket Alfred's firmware does not listen on. */
  wrongSocket: boolean;
}

export const canUseUsb = (): boolean => typeof navigator !== "undefined" && "serial" in navigator;

/** The browser's own list; null when the user closed it. */
export async function choosePort(): Promise<SerialPort | null> {
  try {
    return await navigator.serial.requestPort();
  } catch (e) {
    if (e instanceof DOMException && e.name === "NotFoundError") return null;
    throw e;
  }
}

/** Does it run Alfred's firmware already? */
export async function runsAlfred(port: SerialPort): Promise<boolean> {
  let i: Improv | undefined;
  try {
    i = await Improv.open(port);
    return (await i.firmware(1500)).startsWith("alfred.");
  } catch {
    return false;
  } finally {
    await i?.close();
  }
}

/** A board stopped in its loader. Ends with {@link restart}. */
export class Loader {
  readonly #t: Transport;
  readonly #l: ESPLoader;
  readonly seen: Seen;

  private constructor(t: Transport, l: ESPLoader, seen: Seen) {
    this.#t = t;
    this.#l = l;
    this.seen = seen;
  }

  static async open(port: SerialPort): Promise<Loader> {
    const { ESPLoader, Transport } = await import("esptool-js");
    const t = new Transport(port);
    try {
      const l = new ESPLoader({ transport: t, baudrate: 460800 });
      await l.main();
      const chipName = l.chip.CHIP_NAME;
      const chip = chipId(chipName);
      const flash = l.flashSizeBytes(((await l.detectFlashSize()) ?? "4MB") as Parameters<ESPLoader["flashSizeBytes"]>[0]);
      const mac = await l.chip.readMac(l);
      const board = await recognise({ readReg: (a) => l.readReg(a), writeReg: (a, v) => l.writeReg(a, v) }, chip, flash);
      const wrongSocket = NATIVE_ONLY.includes(chip) && port.getInfo().usbVendorId !== NATIVE_VENDOR;
      return new Loader(t, l, { chip, chipName, flash, mac, board, wrongSocket });
    } catch (e) {
      await t.disconnect().catch(() => undefined);
      throw e;
    }
  }

  /** Everything in its memory. */
  async copy(progress: (part: number) => void, stopped: () => boolean): Promise<Uint8Array | null> {
    const all = new Uint8Array(this.seen.flash);
    for (let at = 0; at < all.length; at += PIECE) {
      if (stopped()) return null;
      all.set(await this.#l.readFlash(at, Math.min(PIECE, all.length - at)), at);
      progress(Math.min(1, (at + PIECE) / all.length));
    }
    return all;
  }

  /** Erase it and write `image` from the start; the board's checksum is compared. */
  async write(image: Uint8Array, progress: (part: number) => void): Promise<void> {
    await this.#l.writeFlash({
      fileArray: [{ data: image, address: 0 }],
      flashMode: "keep",
      flashFreq: "keep",
      flashSize: "keep",
      eraseAll: true,
      compress: true,
      reportProgress: (_i, done, total) => progress(total ? done / total : 0),
    });
  }

  /** Start what is on it and let go of the port. */
  async restart(): Promise<void> {
    await this.#l.after("hard_reset").catch(() => undefined);
    await this.#t.disconnect().catch(() => undefined);
  }
}

/** The board's own firmware once it is up. A board with its own USB leaves the list for a moment as it restarts. */
export async function started(port: SerialPort): Promise<Improv> {
  const { usbVendorId, usbProductId } = port.getInfo();
  const until = Date.now() + START;
  for (;;) {
    const ports = await navigator.serial.getPorts();
    const same = ports.includes(port)
      ? port
      : ports.find((p) => p.getInfo().usbVendorId === usbVendorId && p.getInfo().usbProductId === usbProductId);
    if (same) {
      let i: Improv | undefined;
      try {
        i = await Improv.open(same);
        for (let n = 0; n < 4; n++) {
          const name = await i.firmware(1500).catch(() => "");
          if (name) return i;
        }
      } catch {
        // not there yet
      }
      await i?.close();
    }
    if (Date.now() > until) throw new Error("silent");
    await pause(700);
  }
}

/** Offer `data` as a download. */
export function saveFile(data: Uint8Array, name: string): void {
  const url = URL.createObjectURL(new Blob([data as Uint8Array<ArrayBuffer>], { type: "application/octet-stream" }));
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  document.body.append(a);
  a.click();
  a.remove();
  // Big file: the browser may still be reading it.
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
}
