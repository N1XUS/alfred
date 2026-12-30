// The boards Alfred knows by their parts, and which firmware they get (firmware/esphome/shared/).
// Pins and chips: firmware/esphome/boards/<board>.yaml.

/** Firmware as the hub lists it (GET /api/esphome/firmware). */
export type Catalog = Record<string, { version: string; chip: string; size: number }>;

export interface Check {
  /** I²C address. */
  at: number;
  /** Registers and what they must hold; none: an answer is enough. */
  regs?: readonly (readonly [reg: number, value: number])[];
}

export interface Board {
  /** Key of its description: `devices.board.is_<id>`. */
  id: "es3c28p" | "oled";
  chip: string;
  /** Smallest flash it is sold with, bytes. */
  flash: number;
  sda: number;
  scl: number;
  /** Pin that keeps the touch chip in reset while low. */
  reset?: number;
  checks: readonly Check[];
  /** Firmware id, or one per language on the board. */
  firmware: string | Record<string, string>;
  /** Other boards have the same parts: ask the user whether the screen works. */
  ask?: boolean;
}

const MB = 1024 * 1024;

export const BOARDS: readonly Board[] = [
  {
    id: "es3c28p",
    chip: "esp32s3",
    flash: 16 * MB,
    sda: 16,
    scl: 15,
    reset: 18,
    // FT6336 touch and ES8311 sound chip, read on a real board.
    checks: [
      { at: 0x38, regs: [[0xa3, 0x64]] },
      { at: 0x18, regs: [[0xfd, 0x83], [0xfe, 0x11]] },
    ],
    firmware: { en: "es3c28p-en", uk: "es3c28p-uk" },
  },
  { id: "oled", chip: "esp32", flash: 4 * MB, sda: 21, scl: 22, checks: [{ at: 0x3c }], firmware: "ideaspark-oled-096", ask: true },
];

/** `ESP32-S3` → `esp32s3`. */
export const chipId = (name: string): string => name.toLowerCase().replace(/[^a-z0-9]/g, "");

/** The firmware for a board (null: none it knows, movement only), or undefined when the hub has none for it. */
export function firmwareFor(board: Board | null, chip: string, language: string, catalog: Catalog): string | undefined {
  const id = !board ? chip : typeof board.firmware === "string" ? board.firmware : (board.firmware[language] ?? board.firmware.en);
  return id && catalog[id]?.chip === chip ? id : undefined;
}

/** Chip number in the header of every ESP32 program (`esp_image_header_t.chip_id`). */
const IMAGE_CHIP: Record<string, number> = { esp32: 0, esp32c3: 5, esp32s3: 9, esp32c6: 13 };

/** Could this file be a full copy of such a board's memory? */
export function fitsBoard(file: Uint8Array, chip: string, flash: number): boolean {
  if (file.length !== flash) return false;
  const at = chip === "esp32" ? 0x1000 : 0;
  return file[at] === 0xe9 && file[at + 12] === IMAGE_CHIP[chip] && file[at + 13] === 0;
}
