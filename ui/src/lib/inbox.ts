// The inbox (top-bar bell + sheet): persistent notifications from the hub store (`/api/notifications`), plus the
// attention sources the sheet gathers (approvals, repairs, brief, ideas, discovered devices; each has its own lib).
// Bell count = approvals + problems (repairs: errors / warnings) + unread messages; ideas and the brief don't nag.
import { computed, signal } from "@rivetjs/reactivity";
import { request } from "../api/client.ts";
import { approvals } from "./approvals.ts";
import { repairs } from "./repairs.ts";

export interface HubNotification {
  notification_id: string;
  title: string;
  message: string;
  created_at: string;
  read: boolean;
  /** hub | service | api | ai … */
  source: string;
  /** a UI route (`#/energy`) or a web link */
  link?: string;
}

interface NotificationsReport {
  notifications: HubNotification[];
  unread: number;
}

/** Newest first; null until first loaded. */
export const notifications = signal<HubNotification[] | null>(null);
export const unreadMessages = computed(() => (notifications() ?? []).filter((n) => !n.read));
/** Repairs worth a badge (errors and warnings; admins only, empty otherwise). */
export const problems = computed(() => (repairs()?.issues ?? []).filter((i) => i.severity !== "info"));
export const inboxCount = computed(() => approvals().length + problems().length + unreadMessages().length);
export const inboxOpen = signal(false);

const enc = encodeURIComponent;
let inflight: Promise<void> | null = null;

function apply(r: NotificationsReport): void {
  notifications.set(Array.isArray(r?.notifications) ? r.notifications : []);
}

export function refreshNotifications(): Promise<void> {
  if (!inflight) {
    inflight = request<NotificationsReport>("notifications")
      .then(apply, () => {
        // older hub / signed out: keep the last list
      })
      .finally(() => {
        inflight = null;
      });
  }
  return inflight;
}

export async function dismissNotification(id: string): Promise<void> {
  notifications.update((l) => (l ?? []).filter((n) => n.notification_id !== id));
  apply(await request<NotificationsReport>(`notifications/${enc(id)}/dismiss`, { method: "POST" }));
}

export async function markNotificationRead(id: string): Promise<void> {
  notifications.update((l) => (l ?? []).map((n) => (n.notification_id === id ? { ...n, read: true } : n)));
  apply(await request<NotificationsReport>(`notifications/${enc(id)}/read`, { method: "POST" }));
}

export async function markAllNotificationsRead(): Promise<void> {
  notifications.update((l) => (l ?? []).map((n) => ({ ...n, read: true })));
  apply(await request<NotificationsReport>("notifications/read_all", { method: "POST" }));
}

export async function dismissAllNotifications(): Promise<void> {
  notifications.set([]);
  apply(await request<NotificationsReport>("notifications/dismiss_all", { method: "POST" }));
}
