// Shared materials for the 3D house with two presets that follow the app theme:
// LIGHT = white isometric model (soft, matte, no bloom); DARK = night/neon (translucent walls, neon edges, emissive glass, bloom).
// Materials are created once and re-tinted in place on a theme switch, so the scene graph never has to be rebuilt.
import {
  AdditiveBlending,
  CanvasTexture,
  SRGBColorSpace,
  Color,
  DoubleSide,
  LineBasicMaterial,
  MeshBasicMaterial,
  MeshStandardMaterial,
  NormalBlending,
  type Material,
} from "three";

export type Theme = "light" | "dark";

export interface Mats {
  slab: MeshStandardMaterial;
  slabEdge: LineBasicMaterial;
  wallExt: MeshStandardMaterial;
  wallInt: MeshStandardMaterial;
  wallEdge: LineBasicMaterial;
  wallEdgeInt: LineBasicMaterial;
  frame: MeshStandardMaterial;
  glass: MeshStandardMaterial;
  glassOpen: MeshStandardMaterial;
  stairs: MeshStandardMaterial;
  roof: MeshStandardMaterial;
  roofEdge: LineBasicMaterial;
  roofRib: LineBasicMaterial;
  rail: MeshStandardMaterial;
  ground: MeshStandardMaterial;
  shadow: MeshBasicMaterial;
  radiatorOff: MeshStandardMaterial;
  radiatorOn: MeshStandardMaterial;
  acOff: MeshStandardMaterial;
  acOn: MeshStandardMaterial;
  heatFloor: MeshBasicMaterial;
  pipeHeat: MeshBasicMaterial;
  device: MeshStandardMaterial;
  deviceOn: MeshStandardMaterial;
  lightOn: MeshStandardMaterial;
  halo: MeshBasicMaterial;
  motion: MeshBasicMaterial;
  danger: MeshStandardMaterial;
  screenOn: MeshBasicMaterial;
  screenOff: MeshStandardMaterial;
  signal: MeshBasicMaterial;
  cone: MeshBasicMaterial;
  boiler: MeshStandardMaterial;
  garageDoor: MeshStandardMaterial;
  furniture: MeshStandardMaterial;
  draught: MeshBasicMaterial;
  // wall heating panel (off: a faint panel on the wall face; on: warm glow)
  wallHeatOff: MeshStandardMaterial;
  wallHeatOn: MeshStandardMaterial;
  // plant equipment
  tank: MeshStandardMaterial;
  pump: MeshStandardMaterial;
  battery: MeshStandardMaterial;
  batteryLevel: MeshBasicMaterial;
  equipGlow: MeshBasicMaterial;
  solar: MeshStandardMaterial;
  solarOn: MeshStandardMaterial;
  solarEdge: LineBasicMaterial;
  // device glyphs
  puck: MeshStandardMaterial;
  thermoTarget: MeshBasicMaterial;
  thermoCurrent: MeshBasicMaterial;
  water: MeshStandardMaterial;
  curtain: MeshStandardMaterial;
  vacuum: MeshStandardMaterial;
}

export const HEAT = new Color("#ff9a4d");
export const COOL = new Color("#5fd7ff");
export const NEON = new Color("#7fb0ff");

export function createMats(): Mats {
  const std = (o: ConstructorParameters<typeof MeshStandardMaterial>[0]) => new MeshStandardMaterial({ roughness: 0.85, metalness: 0, ...o });
  return {
    slab: std({}),
    slabEdge: new LineBasicMaterial({ transparent: true }),
    wallExt: std({ side: DoubleSide }),
    wallInt: std({ side: DoubleSide }),
    wallEdge: new LineBasicMaterial({ transparent: true }),
    wallEdgeInt: new LineBasicMaterial({ transparent: true }),
    frame: std({ roughness: 0.5 }),
    glass: std({ transparent: true, side: DoubleSide, roughness: 0.15 }),
    glassOpen: std({ transparent: true, side: DoubleSide, roughness: 0.15 }),
    stairs: std({}),
    roof: std({ transparent: true, side: DoubleSide, depthWrite: false }),
    roofEdge: new LineBasicMaterial({ transparent: true }),
    roofRib: new LineBasicMaterial({ transparent: true }),
    rail: std({ transparent: true }),
    ground: std({ roughness: 1 }),
    shadow: new MeshBasicMaterial({ transparent: true, depthWrite: false }),
    radiatorOff: std({ roughness: 0.4 }),
    radiatorOn: std({ roughness: 0.4 }),
    acOff: std({ roughness: 0.4 }),
    acOn: std({ roughness: 0.4 }),
    heatFloor: new MeshBasicMaterial({ transparent: true, depthWrite: false, blending: AdditiveBlending }),
    pipeHeat: new MeshBasicMaterial({ transparent: true, depthWrite: false }),
    device: std({ roughness: 0.5 }),
    deviceOn: std({ roughness: 0.5 }),
    lightOn: std({}),
    halo: new MeshBasicMaterial({ transparent: true, depthWrite: false, blending: AdditiveBlending, map: radialTexture() }),
    motion: new MeshBasicMaterial({ transparent: true, depthWrite: false, side: DoubleSide }),
    danger: std({}),
    screenOn: new MeshBasicMaterial({}),
    screenOff: std({ roughness: 0.3 }),
    signal: new MeshBasicMaterial({ transparent: true, depthWrite: false, side: DoubleSide, blending: AdditiveBlending }),
    cone: new MeshBasicMaterial({ transparent: true, depthWrite: false, side: DoubleSide }),
    boiler: std({ roughness: 0.5 }),
    garageDoor: std({ roughness: 0.5, metalness: 0.2 }),
    furniture: std({}),
    draught: new MeshBasicMaterial({ transparent: true, depthWrite: false, blending: AdditiveBlending }),
    wallHeatOff: std({ transparent: true, roughness: 0.6 }),
    wallHeatOn: std({ transparent: true, roughness: 0.6 }),
    tank: std({ roughness: 0.35, metalness: 0.2 }),
    pump: std({ roughness: 0.45, metalness: 0.2 }),
    battery: std({ roughness: 0.5 }),
    batteryLevel: new MeshBasicMaterial({}),
    equipGlow: new MeshBasicMaterial({ transparent: true, depthWrite: false, side: DoubleSide }),
    solar: std({ roughness: 0.25, metalness: 0.3 }),
    solarOn: std({ roughness: 0.25, metalness: 0.3 }),
    solarEdge: new LineBasicMaterial({ transparent: true }),
    puck: std({ roughness: 0.5 }),
    thermoTarget: new MeshBasicMaterial({}),
    thermoCurrent: new MeshBasicMaterial({}),
    water: std({ roughness: 0.2 }),
    curtain: std({ transparent: true, side: DoubleSide, roughness: 0.95 }),
    vacuum: std({ roughness: 0.4, metalness: 0.1 }),
  };
}

/** Soft radial falloff (white centre → transparent edge) for light pools on the floor. */
function radialTexture(): CanvasTexture | null {
  if (typeof document === "undefined") return null;
  const c = document.createElement("canvas");
  c.width = c.height = 128;
  const g = c.getContext("2d")!;
  const gr = g.createRadialGradient(64, 64, 0, 64, 64, 64);
  gr.addColorStop(0, "rgba(255,255,255,1)");
  gr.addColorStop(0.45, "rgba(255,255,255,0.45)");
  gr.addColorStop(1, "rgba(255,255,255,0)");
  g.fillStyle = gr;
  g.fillRect(0, 0, 128, 128);
  const t = new CanvasTexture(c);
  t.colorSpace = SRGBColorSpace;
  return t;
}

/** Re-tint every shared material for a theme. */
export function applyTheme(m: Mats, theme: Theme): void {
  const dark = theme === "dark";
  const set = (mat: MeshStandardMaterial, color: string, o: { emissive?: string; ei?: number; opacity?: number; rough?: number } = {}) => {
    mat.color.set(color);
    mat.emissive.set(o.emissive ?? "#000000");
    mat.emissiveIntensity = o.ei ?? 1;
    if (o.opacity !== undefined) mat.opacity = o.opacity;
    if (o.rough !== undefined) mat.roughness = o.rough;
    mat.needsUpdate = true;
  };
  const line = (mat: LineBasicMaterial, color: string, opacity: number) => {
    mat.color.set(color);
    mat.opacity = opacity;
    mat.visible = opacity > 0;
  };
  if (dark) {
    set(m.slab, "#1a1f2b", { rough: 0.7 });
    line(m.slabEdge, "#7fb0ff", 0.35);
    set(m.wallExt, "#1c2436", { opacity: 0.5, rough: 0.4 });
    set(m.wallInt, "#2a3348", { opacity: 0.35, rough: 0.6 });
    m.wallExt.transparent = m.wallInt.transparent = true;
    m.wallExt.depthWrite = m.wallInt.depthWrite = false;
    line(m.wallEdge, "#7fb0ff", 0.75);
    line(m.wallEdgeInt, "#7fb0ff", 0.3);
    set(m.frame, "#dfe8ff", { emissive: "#9fc4ff", ei: 0.6, rough: 0.4 });
    set(m.glass, "#ffd9a8", { emissive: "#ffb866", ei: 1.1, opacity: 0.85 });
    set(m.glassOpen, "#9fe8ff", { emissive: "#5fd7ff", ei: 1.2, opacity: 0.8 });
    set(m.stairs, "#2a3348", { emissive: "#7fb0ff", ei: 0.06, rough: 0.6 }); // floor-like, faint neon
    set(m.roof, "#3a4a6e", { emissive: "#1a2a50", ei: 0.6, opacity: 0.28, rough: 0.3 });
    line(m.roofEdge, "#7fb0ff", 0.9);
    line(m.roofRib, "#7fb0ff", 0.25);
    set(m.rail, "#aed0ff", { opacity: 0.25 });
    set(m.ground, "#0b0e16");
    m.shadow.color.set("#000000");
    m.shadow.opacity = 0.5;
    set(m.radiatorOff, "#8a93a6", { rough: 0.4 });
    set(m.radiatorOn, "#e9e9ee", { emissive: "#ff9a4d", ei: 0.9 });
    set(m.acOff, "#8a93a6");
    set(m.acOn, "#dff6ff", { emissive: "#5fd7ff", ei: 0.9 });
    m.heatFloor.color.set("#ff8a3d");
    m.pipeHeat.color.set("#ffb066");
    set(m.device, "#8fa0c0", { emissive: "#7fb0ff", ei: 0.35 });
    set(m.deviceOn, "#bfffe6", { emissive: "#3cf0b0", ei: 0.9 });
    set(m.lightOn, "#fff3c4", { emissive: "#ffd27a", ei: 1.6 });
    m.halo.color.set("#ffcf7a");
    m.motion.color.set("#c08bff");
    set(m.danger, "#ff6b6b", { emissive: "#ff3b3b", ei: 1.2 });
    m.screenOn.color.set("#3a7bff");
    set(m.screenOff, "#111520");
    m.signal.color.set("#3cf0b0");
    m.cone.color.set("#9fc4ff");
    set(m.boiler, "#f2f3f6", { emissive: "#ff9a4d", ei: 0.25 });
    set(m.garageDoor, "#d7dbe4", { emissive: "#2b4f8f", ei: 0.2 });
    set(m.furniture, "#2a3142", { emissive: "#7fb0ff", ei: 0.05 });
    m.draught.color.set("#5fd7ff");
    set(m.wallHeatOff, "#3a4458", { opacity: 0.45, emissive: "#ff9a4d", ei: 0.05 });
    set(m.wallHeatOn, "#ffb27a", { opacity: 0.85, emissive: "#ff8a3d", ei: 1.1 });
    set(m.tank, "#cfd8e8", { emissive: "#5fd7ff", ei: 0.12 });
    set(m.pump, "#d9534f", { emissive: "#ff3b3b", ei: 0.25 });
    set(m.battery, "#dfe5ef", { emissive: "#7fb0ff", ei: 0.15 });
    m.batteryLevel.color.set("#3cf0b0");
    m.equipGlow.color.set("#ff9a4d");
    set(m.solar, "#14264d", { emissive: "#1d3a7a", ei: 0.35, rough: 0.25 });
    set(m.solarOn, "#1d3a7a", { emissive: "#4f8bff", ei: 1.0, rough: 0.25 });
    line(m.solarEdge, "#9fc4ff", 0.7);
    set(m.puck, "#dfe8ff", { emissive: "#9fc4ff", ei: 0.35 });
    m.thermoTarget.color.set("#ff9a4d");
    m.thermoCurrent.color.set("#e8f0ff");
    set(m.water, "#5fd7ff", { emissive: "#5fd7ff", ei: 0.8 });
    set(m.curtain, "#c9b8ff", { emissive: "#7f6bff", ei: 0.25, opacity: 0.75 });
    set(m.vacuum, "#2a3142", { emissive: "#7fb0ff", ei: 0.2 });
  } else {
    set(m.slab, "#e9ebef");
    line(m.slabEdge, "#000000", 0);
    set(m.wallExt, "#ffffff", { opacity: 1, rough: 0.9 });
    set(m.wallInt, "#f6f7f9", { opacity: 1, rough: 0.9 });
    m.wallExt.transparent = m.wallInt.transparent = false;
    m.wallExt.depthWrite = m.wallInt.depthWrite = true;
    line(m.wallEdge, "#9aa3b5", 0.35);
    line(m.wallEdgeInt, "#9aa3b5", 0.2);
    set(m.frame, "#ffffff", { rough: 0.5 });
    set(m.glass, "#bfe3ff", { opacity: 0.6, emissive: "#9fd2ff", ei: 0.15 });
    set(m.glassOpen, "#7fe0ff", { emissive: "#5fd7ff", ei: 0.6, opacity: 0.85 });
    set(m.stairs, "#eceef2"); // same as the floor slab
    set(m.roof, "#cfd6e2", { opacity: 0.28 });
    line(m.roofEdge, "#9aa3b5", 0.6);
    line(m.roofRib, "#9aa3b5", 0.2);
    set(m.rail, "#ffffff", { opacity: 0.85 });
    set(m.ground, "#eef0f4");
    m.shadow.color.set("#3a4560");
    m.shadow.opacity = 0.18;
    set(m.radiatorOff, "#f4f5f7", { rough: 0.4 });
    set(m.radiatorOn, "#ffb27a", { emissive: "#ff8a3d", ei: 0.55 });
    set(m.acOff, "#f4f5f7");
    set(m.acOn, "#dff6ff", { emissive: "#38bdf8", ei: 0.5 });
    m.heatFloor.color.set("#ff9a4d");
    m.pipeHeat.color.set("#ff8a3d");
    set(m.device, "#6b7280", { rough: 0.5 });
    set(m.deviceOn, "#34d399", { emissive: "#10b981", ei: 0.4 });
    set(m.lightOn, "#fff3c4", { emissive: "#ffcc55", ei: 1 });
    m.halo.color.set("#ffc94d");
    m.motion.color.set("#a855f7");
    set(m.danger, "#ef4444", { emissive: "#ef4444", ei: 0.5 });
    m.screenOn.color.set("#60a5fa");
    set(m.screenOff, "#1f2430");
    m.signal.color.set("#10b981");
    m.cone.color.set("#60a5fa");
    set(m.boiler, "#fbe9dc", { rough: 0.5 });
    set(m.garageDoor, "#eef0f4", { rough: 0.5 });
    set(m.furniture, "#e7e4df");
    m.draught.color.set("#38bdf8");
    set(m.wallHeatOff, "#f1e6dc", { opacity: 0.6, rough: 0.6 });
    set(m.wallHeatOn, "#ffb27a", { emissive: "#ff8a3d", ei: 0.55, opacity: 0.95, rough: 0.6 });
    set(m.tank, "#f4f6fa", { rough: 0.35 });
    set(m.pump, "#dc2626", { rough: 0.45 });
    set(m.battery, "#f4f5f7", { rough: 0.5 });
    m.batteryLevel.color.set("#10b981");
    m.equipGlow.color.set("#ff8a3d");
    set(m.solar, "#1e3a8a", { rough: 0.25 });
    set(m.solarOn, "#2563eb", { emissive: "#3b82f6", ei: 0.45, rough: 0.25 });
    line(m.solarEdge, "#c7d2fe", 0.9);
    set(m.puck, "#ffffff", { rough: 0.5 });
    m.thermoTarget.color.set("#f97316");
    m.thermoCurrent.color.set("#374151");
    set(m.water, "#38bdf8", { emissive: "#0ea5e9", ei: 0.3 });
    set(m.curtain, "#e9e2f7", { opacity: 0.92 });
    set(m.vacuum, "#374151", { rough: 0.4 });
  }
  m.heatFloor.opacity = dark ? 0.3 : 0.35;
  m.halo.opacity = dark ? 0.55 : 0.28;
  m.halo.blending = dark ? AdditiveBlending : NormalBlending; // additive white discs on the white preset read as holes
  m.halo.needsUpdate = true;
  m.motion.opacity = 0.6;
  m.signal.opacity = 0.5;
  m.cone.opacity = dark ? 0.12 : 0.1;
  m.draught.opacity = 0.8;
  m.equipGlow.opacity = dark ? 0.55 : 0.45;
  m.equipGlow.blending = dark ? AdditiveBlending : NormalBlending;
  m.equipGlow.needsUpdate = true;
  m.pipeHeat.opacity = 0.9;
  m.pipeHeat.blending = dark ? AdditiveBlending : NormalBlending; // additive glow vanishes on the white preset
}

export function disposeMats(m: Mats): void {
  m.halo.map?.dispose();
  for (const v of Object.values(m)) (v as Material).dispose();
}
