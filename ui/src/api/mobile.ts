// Phone app (docs/mobile-api.md): pairing QR, paired phones, phone settings (admin), own location privacy.
import { request } from "./client.ts";

export interface Phone {
  id: string;
  name: string;
  user_id: string;
  user_name: string | null;
  model: string;
  os: string;
  os_version: string;
  app_version: string;
  push: boolean;
  push_platform: string;
  push_e2e: boolean;
  created_at: string;
  last_seen: string | null;
  battery: number | null;
  device_tracker: string;
  notify_service: string;
}

export interface PairCode {
  /** JSON text shown as the QR code. */
  qr: string;
  payload: { pair_code: string; local_url: string; remote_url?: string; name: string };
  expires_at: string;
  user_id: string;
  /** Short code to type in the app (`K7QM-2XRP`); null while short codes are locked. */
  short_code: string | null;
  /** 6 digits the app shows after looking the short code up (key check). */
  check_code: string | null;
  /** Short codes are off until then (too many wrong codes hub-wide). */
  short_locked_until: string | null;
}

export interface PhoneSettings {
  home_ssids: string[];
  min_accuracy_m: number;
  location_retention_days: number;
  apns: { key_id: string; team_id: string; bundle_id: string; environment: "production" | "sandbox"; key_set: boolean; configured: boolean };
}

export type LocationVisibility = "everyone" | "admins" | "only_me";

const enc = encodeURIComponent;

export const mobileApi = {
  phones: () => request<Phone[]>("mobile/devices"),
  pair: (userId?: string) => request<PairCode>("mobile/pair", { method: "POST", body: { user_id: userId, local_url: location.origin } }),
  pairStatus: () => request<{ short_locked_until: string | null }>("mobile/pair/status"),
  rename: (id: string, name: string) => request<Phone>(`mobile/devices/${enc(id)}`, { method: "PATCH", body: { name } }),
  revoke: (id: string) => request<{ revoked: boolean }>(`mobile/devices/${enc(id)}`, { method: "DELETE" }),
  test: (id: string) => request<{ sent: boolean }>(`mobile/devices/${enc(id)}/test`, { method: "POST", body: {} }),
  settings: () => request<PhoneSettings>("mobile/settings"),
  saveSettings: (body: {
    home_ssids: string[];
    min_accuracy_m: number;
    location_retention_days: number;
    apns: { key_id: string; team_id: string; bundle_id: string; environment: string; key_p8?: string };
    clear_key?: boolean;
  }) => request<PhoneSettings>("mobile/settings", { method: "PUT", body }),
  privacy: () => request<{ visibility: LocationVisibility }>("mobile/privacy"),
  setPrivacy: (visibility: LocationVisibility) => request<{ visibility: LocationVisibility }>("mobile/privacy", { method: "PUT", body: { visibility } }),
};
