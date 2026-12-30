// i18n: strict
// The one "Add device" sheet (components/AddDevice.tsx, admins only): opened from Home, Integrations and the ⌘K
// palette. The Shell mounts it on the first open and keeps it (so closing can animate).
import { signal } from "@rivetjs/reactivity";

export const addDeviceOpen = signal(false);
export const addDeviceMounted = signal(false);

export function openAddDevice(): void {
  addDeviceMounted.set(true);
  addDeviceOpen.set(true);
}

/** "Add an ESP32 board" (components/AddBoard.tsx), opened from the sheet above. */
export const addBoardOpen = signal(false);
export const addBoardMounted = signal(false);

export function openAddBoard(): void {
  addDeviceOpen.set(false);
  addBoardMounted.set(true);
  addBoardOpen.set(true);
}
