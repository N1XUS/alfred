import { signal } from "@rivetjs/reactivity";

/** Entity shown in the detail dialog (null = closed). */
export const detailEntity = signal<string | null>(null);
export const detailOpen = signal(false);

/** Device shown in the same dialog instead of an entity (null = entity view). */
export const detailDevice = signal<string | null>(null);

/** "Replace with…" dialog over the device page: the device to replace. */
export const replaceDevice = signal<string | null>(null);
export const replaceOpen = signal(false);

export function openReplace(deviceId: string): void {
  replaceDevice.set(deviceId);
  replaceOpen.set(true);
}

export function openEntity(entityId: string): void {
  detailDevice.set(null);
  detailEntity.set(entityId);
  detailOpen.set(true);
}

export function openDevice(deviceId: string): void {
  detailEntity.set(null);
  detailDevice.set(deviceId);
  detailOpen.set(true);
}
