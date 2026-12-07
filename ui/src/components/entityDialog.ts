import { signal } from "@rivetjs/reactivity";

/** Entity shown in the detail dialog (null = closed). */
export const detailEntity = signal<string | null>(null);
export const detailOpen = signal(false);

export function openEntity(entityId: string): void {
  detailEntity.set(entityId);
  detailOpen.set(true);
}
