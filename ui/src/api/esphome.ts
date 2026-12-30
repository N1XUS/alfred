// Alfred's own firmware for ESP32 boards (admins; docs/esp32-boards.md).
import type { Catalog } from "../lib/esp/boards.ts";
import { rawRequest, request } from "./client.ts";

export const boardFirmware = () => request<Catalog>("esphome/firmware");

/** The file for an empty board, checked by the hub. */
export async function boardImage(id: string): Promise<Uint8Array> {
  const res = await rawRequest(`esphome/firmware/${encodeURIComponent(id)}`);
  return new Uint8Array(await res.arrayBuffer());
}
