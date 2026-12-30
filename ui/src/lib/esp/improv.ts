// Wi-Fi for a board over its USB cable: the open "Improv" serial protocol, which Alfred's firmware speaks
// (firmware/esphome/features/shared-base.yaml). Frames travel between the board's ordinary log lines.

const HEAD = [0x49, 0x4d, 0x50, 0x52, 0x4f, 0x56, 1]; // "IMPROV", version 1
const TYPE = { state: 1, error: 2, command: 3, result: 4 } as const;
const COMMAND = { wifi: 1, state: 2, info: 3, networks: 4 } as const;
const CONNECTED = 4;

export interface Frame {
  type: number;
  data: Uint8Array;
}

export function frame(type: number, data: readonly number[]): Uint8Array {
  const body = [...HEAD, type, data.length, ...data];
  return Uint8Array.from([...body, body.reduce((a, b) => a + b, 0) & 0xff]);
}

/** Picks frames out of whatever the board sends. */
export class Frames {
  #buf: number[] = [];
  push(bytes: Uint8Array): Frame[] {
    const out: Frame[] = [];
    for (const b of bytes) {
      this.#buf.push(b);
      const n = this.#buf.length;
      if (n <= HEAD.length) {
        if (b !== HEAD[n - 1]) this.#buf = b === HEAD[0] ? [b] : [];
        continue;
      }
      if (n < 9 || n < 10 + this.#buf[8]) continue;
      const sum = this.#buf.slice(0, -1).reduce((a, x) => a + x, 0) & 0xff;
      if (sum === b) out.push({ type: this.#buf[7], data: Uint8Array.from(this.#buf.slice(9, -1)) });
      this.#buf = [];
    }
    return out;
  }
}

/** A command's answer: which command, and its texts. */
export function texts(data: Uint8Array): { command: number; texts: string[] } {
  const out: string[] = [];
  const end = Math.min(data.length, 2 + (data[1] ?? 0));
  for (let i = 2; i < end; i += 1 + data[i]) out.push(new TextDecoder().decode(data.slice(i + 1, Math.min(end, i + 1 + data[i]))));
  return { command: data[0], texts: out };
}

const lengthAnd = (s: string) => {
  const b = new TextEncoder().encode(s);
  return [b.length, ...b];
};
export function wifiCommand(ssid: string, password: string): Uint8Array {
  const data = [...lengthAnd(ssid), ...lengthAnd(password)];
  return frame(TYPE.command, [COMMAND.wifi, data.length, ...data]);
}

export interface Network {
  name: string;
  signal: number;
  secured: boolean;
}
/** Strongest first, each name once. */
export function networks(answers: readonly string[][]): Network[] {
  const best = new Map<string, Network>();
  for (const [name, signal, secured] of answers) {
    if (!name) continue;
    const n = { name, signal: Number(signal) || -100, secured: secured !== "NO" };
    if (n.signal > (best.get(name)?.signal ?? -Infinity)) best.set(name, n);
  }
  return [...best.values()].sort((a, b) => b.signal - a.signal);
}

/** The board's address in `http://192.168.1.5/`. */
export function hostOf(url: string | undefined): string | null {
  try {
    const h = new URL(url ?? "").hostname;
    return h && h !== "0.0.0.0" ? h : null;
  } catch {
    return null;
  }
}

/** The board refused the network. */
export class WifiRefused extends Error {}

/** A board's serial port, open while this lives. */
export class Improv {
  readonly #port: SerialPort;
  readonly #reader: ReadableStreamDefaultReader<Uint8Array>;
  readonly #listeners = new Set<(f: Frame) => void>();
  #closed = false;

  private constructor(port: SerialPort) {
    this.#port = port;
    this.#reader = port.readable!.getReader();
    void this.#run();
  }

  static async open(port: SerialPort): Promise<Improv> {
    await port.open({ baudRate: 115200 });
    // These lines restart some boards while set.
    await port.setSignals({ dataTerminalReady: false, requestToSend: false }).catch(() => undefined);
    return new Improv(port);
  }

  async #run(): Promise<void> {
    const frames = new Frames();
    try {
      for (;;) {
        const { value, done } = await this.#reader.read();
        if (done) break;
        for (const f of frames.push(value)) for (const l of this.#listeners) l(f);
      }
    } catch {
      // unplugged: whoever waits for an answer times out
    } finally {
      this.#closed = true;
    }
  }

  async close(): Promise<void> {
    await this.#reader.cancel().catch(() => undefined);
    this.#reader.releaseLock();
    await this.#port.close().catch(() => undefined);
  }

  /** Send, then look at every frame until `take` returns something. */
  async #ask<T>(bytes: Uint8Array, timeout: number, take: (f: Frame) => T | undefined): Promise<T> {
    if (this.#closed) throw new Error("closed");
    let stop = () => {};
    const answer = new Promise<T>((resolve, reject) => {
      const listener = (f: Frame) => {
        try {
          const v = take(f);
          if (v !== undefined) resolve(v);
        } catch (e) {
          reject(e instanceof Error ? e : new Error(String(e)));
        }
      };
      this.#listeners.add(listener);
      const timer = setTimeout(() => reject(new Error("timeout")), timeout);
      stop = () => {
        clearTimeout(timer);
        this.#listeners.delete(listener);
      };
    });
    answer.catch(() => undefined);
    try {
      const w = this.#port.writable!.getWriter();
      try {
        await w.write(bytes);
      } finally {
        w.releaseLock();
      }
      return await answer;
    } finally {
      stop();
    }
  }

  #result(command: number) {
    return (f: Frame): string[] | undefined => {
      if (f.type !== TYPE.result) return undefined;
      const r = texts(f.data);
      return r.command === command ? r.texts : undefined;
    };
  }

  /** The firmware's project name, e.g. `alfred.esp32`. */
  async firmware(timeout = 1000): Promise<string> {
    return (await this.#ask(frame(TYPE.command, [COMMAND.info, 0]), timeout, this.#result(COMMAND.info)))[0] ?? "";
  }

  /** The board's address if it is on Wi-Fi already. */
  async address(): Promise<string | null> {
    const waiting = frame(TYPE.command, [COMMAND.state, 0]);
    const result = this.#result(COMMAND.state);
    return this.#ask<string | null>(waiting, 3000, (f) => {
      if (f.type === TYPE.state && f.data[0] !== CONNECTED) return null;
      const r = result(f);
      return r && hostOf(r[0]);
    }).catch(() => null);
  }

  async networks(): Promise<Network[]> {
    const got: string[][] = [];
    const result = this.#result(COMMAND.networks);
    await this.#ask(frame(TYPE.command, [COMMAND.networks, 0]), 10_000, (f) => {
      const r = result(f);
      if (r?.length) got.push(r);
      return r && !r.length ? true : undefined;
    });
    return networks(got);
  }

  /** Join a network; the board's address there. */
  async connect(ssid: string, password: string): Promise<string | null> {
    const result = this.#result(COMMAND.wifi);
    return this.#ask<string | null>(wifiCommand(ssid, password), 75_000, (f) => {
      if (f.type === TYPE.error && f.data[0] !== 0) throw new WifiRefused();
      const r = result(f);
      return r && hostOf(r[0]);
    });
  }
}
