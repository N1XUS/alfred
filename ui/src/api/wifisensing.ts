// Wi-Fi sensing (CSI presence nodes): read through the `wifi_sensing.list_nodes` service response.
import { api } from "./client.ts";

export type NodeStatus = "quiet" | "motion" | "offline" | "calibrating" | "disabled";

export interface CsiNode {
  id: string;
  name: string;
  status: NodeStatus;
  enabled: boolean;
  area: string | null;
  area_name: string | null;
  room_source: string;
  source: "esphome" | "mqtt";
  score: number | null;
  normalized: number | null;
  threshold: number;
  calibrated: boolean;
  calibrated_at: string | null;
  calibrating_until: string | null;
  last_calibration: { ok: boolean; message: string } | null;
  last_seen: string | null;
}

export interface NodesResponse {
  nodes: CsiNode[];
  candidates: { id: string; name: string }[];
  hints: string[];
}

export async function listNodes(): Promise<NodesResponse> {
  const r = await api.callService("wifi_sensing", "list_nodes", {});
  return r.response as NodesResponse;
}

export async function calibrateNode(node: string, seconds = 60): Promise<{ message: string; until: string }> {
  const r = await api.callService("wifi_sensing", "calibrate", { node, seconds });
  return r.response as { message: string; until: string };
}
