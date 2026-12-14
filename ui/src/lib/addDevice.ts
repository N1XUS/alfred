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
