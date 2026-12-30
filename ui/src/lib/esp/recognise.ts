// Which board is it? Asks the chips on the board's I²C wires, by moving the wires through the ESP32's pin registers
// from here. Nothing is written to the board's memory. Tried on a real ES3C28P (docs/design/esp32-setup.md).
import { BOARDS, type Board } from "./boards.ts";

/** Register access of a connected chip (esptool's `readReg` / `writeReg`). */
export interface Registers {
  readReg(addr: number): Promise<number>;
  writeReg(addr: number, value: number): Promise<void>;
}

interface Pins {
  gpio: number;
  /** GPIO_FUNC0_OUT_SEL_CFG_REG. */
  outSel: number;
  /** IO_MUX register of a pin. */
  mux: (pin: number) => number | undefined;
  /** MCU_SEL value that hands the pin to the GPIO registers. */
  gpioFunction: number;
}

const PINS: Record<string, Pins> = {
  esp32s3: { gpio: 0x60004000, outSel: 0x60004554, mux: (p) => 0x60009004 + 4 * p, gpioFunction: 1 },
  // On the first ESP32 these addresses follow no order.
  esp32: { gpio: 0x3ff44000, outSel: 0x3ff44530, mux: (p) => ({ 21: 0x3ff4907c, 22: 0x3ff49080 })[p], gpioFunction: 2 },
};

const OUT_SET = 0x08;
const OUT_CLEAR = 0x0c;
const ENABLE_SET = 0x24;
const ENABLE_CLEAR = 0x28;
const IN = 0x3c;

const pause = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** I²C with two pins, each either pulled low or let go (then the board's resistor pulls it up). */
export class Wires {
  readonly #r: Registers;
  readonly #p: Pins;
  readonly #sda: number;
  readonly #scl: number;

  constructor(r: Registers, chip: string, sda: number, scl: number) {
    const p = PINS[chip];
    if (!p) throw new Error(`no pin map for ${chip}`);
    this.#r = r;
    this.#p = p;
    this.#sda = sda;
    this.#scl = scl;
  }

  async #claim(pin: number, pullUp: boolean): Promise<void> {
    const mux = this.#p.mux(pin);
    if (mux === undefined) throw new Error(`pin ${pin} is not mapped`);
    await this.#r.writeReg(mux, (this.#p.gpioFunction << 12) | (2 << 10) | (1 << 9) | (pullUp ? 1 << 8 : 0));
    await this.#r.writeReg(this.#p.outSel + 4 * pin, 0x100 | (1 << 10));
  }
  #low = (pin: number) => this.#r.writeReg(this.#p.gpio + ENABLE_SET, 1 << pin);
  #free = (pin: number) => this.#r.writeReg(this.#p.gpio + ENABLE_CLEAR, 1 << pin);
  #read = async (pin: number) => ((await this.#r.readReg(this.#p.gpio + IN)) >>> pin) & 1;

  async open(): Promise<void> {
    for (const pin of [this.#sda, this.#scl]) {
      await this.#claim(pin, true);
      await this.#r.writeReg(this.#p.gpio + OUT_CLEAR, 1 << pin);
      await this.#free(pin);
    }
  }
  /** Both wires up? Else nothing can be on them. */
  async idle(): Promise<boolean> {
    return (await this.#read(this.#sda)) === 1 && (await this.#read(this.#scl)) === 1;
  }
  async close(): Promise<void> {
    await this.#free(this.#sda);
    await this.#free(this.#scl);
  }
  /** Take a chip out of reset. */
  async reset(pin: number): Promise<void> {
    await this.#claim(pin, false);
    await this.#r.writeReg(this.#p.gpio + OUT_CLEAR, 1 << pin);
    await this.#low(pin);
    await pause(20);
    await this.#r.writeReg(this.#p.gpio + OUT_SET, 1 << pin);
    await pause(300);
  }

  async #start(): Promise<void> {
    await this.#free(this.#sda);
    await this.#free(this.#scl);
    await this.#low(this.#sda);
    await this.#low(this.#scl);
  }
  async #stop(): Promise<void> {
    await this.#low(this.#sda);
    await this.#free(this.#scl);
    await this.#free(this.#sda);
  }
  /** Did someone take the byte? */
  async #write(byte: number): Promise<boolean> {
    for (let i = 7; i >= 0; i--) {
      await ((byte >> i) & 1 ? this.#free(this.#sda) : this.#low(this.#sda));
      await this.#free(this.#scl);
      await this.#low(this.#scl);
    }
    await this.#free(this.#sda);
    await this.#free(this.#scl);
    const taken = (await this.#read(this.#sda)) === 0;
    await this.#low(this.#scl);
    return taken;
  }
  /** Last byte of a read. */
  async #readByte(): Promise<number> {
    let v = 0;
    await this.#free(this.#sda);
    for (let i = 0; i < 8; i++) {
      await this.#free(this.#scl);
      v = (v << 1) | (await this.#read(this.#sda));
      await this.#low(this.#scl);
    }
    await this.#free(this.#sda);
    await this.#free(this.#scl);
    await this.#low(this.#scl);
    return v;
  }

  async answers(at: number): Promise<boolean> {
    await this.#start();
    const ok = await this.#write(at << 1);
    await this.#stop();
    return ok;
  }
  async register(at: number, reg: number): Promise<number | null> {
    await this.#start();
    let v: number | null = null;
    if ((await this.#write(at << 1)) && (await this.#write(reg))) {
      await this.#start();
      if (await this.#write((at << 1) | 1)) v = await this.#readByte();
    }
    await this.#stop();
    return v;
  }
}

async function matches(r: Registers, b: Board): Promise<boolean> {
  const w = new Wires(r, b.chip, b.sda, b.scl);
  await w.open();
  try {
    if (!(await w.idle())) return false;
    if (b.reset !== undefined) await w.reset(b.reset);
    for (const c of b.checks) {
      if (!c.regs) {
        if (!(await w.answers(c.at))) return false;
      } else for (const [reg, want] of c.regs) if ((await w.register(c.at, reg)) !== want) return false;
    }
    return true;
  } finally {
    await w.close();
  }
}

/** The known board this is, or null. */
export async function recognise(r: Registers, chip: string, flash: number): Promise<Board | null> {
  for (const b of BOARDS) if (b.chip === chip && flash >= b.flash && (await matches(r, b))) return b;
  return null;
}
