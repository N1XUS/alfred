// The 3D house renderer: one scene graph, two theme presets (light = white isometric, dark = neon + bloom), render on
// demand only (controls / transitions / data / resize), ambient effects capped at 15 fps and paused off-screen or in a
// hidden tab. One hemisphere + one directional light, no shadow maps, DPR ≤ 1.5, bloom at half resolution (dark only).
import {
  Box3,
  Color,
  DirectionalLight,
  FogExp2,
  HemisphereLight,
  Mesh,
  MeshStandardMaterial,
  ACESFilmicToneMapping,
  AddEquation,
  CustomBlending,
  OneFactor,
  ZeroFactor,
  type ShaderMaterial,
  NoToneMapping,
  PerspectiveCamera,
  Plane,
  PlaneGeometry,
  Raycaster,
  Scene,
  SRGBColorSpace,
  Vector2,
  Vector3,
  WebGLRenderer,
  Group,
  type Object3D,
} from "three";
import { OrbitControls } from "three/examples/jsm/controls/OrbitControls.js";
import { EffectComposer } from "three/examples/jsm/postprocessing/EffectComposer.js";
import { OutputPass } from "three/examples/jsm/postprocessing/OutputPass.js";
import { RenderPass } from "three/examples/jsm/postprocessing/RenderPass.js";
import { UnrealBloomPass } from "three/examples/jsm/postprocessing/UnrealBloomPass.js";
import type { HouseResponse } from "../../../api/house.ts";
import { buildHouse, disposeTree, oklabToColor, type Built, type FloorObj } from "./build.ts";
import { applyDevices, buildDevices, disposeDyn, tickDevices, type Dyn, type LiveSnap } from "./devices.ts";
import { applyTheme, createMats, disposeMats, type Mats, type Theme } from "./materials.ts";

export type { LiveSnap, Glyph, DevLive, EquipLive } from "./devices.ts";
export type Pick =
  | { kind: "room"; roomId: string; floorId: string }
  | { kind: "device"; entityId: string; floorId: string }
  | { kind: "emitter"; id: string; floorId: string }
  | { kind: "equipment"; id: string; floorId: string }
  | { kind: "floor"; floorId: string; x: number; y: number };

const AMBIENT_MS = 1000 / 15;
const AMBIENT_IDLE_MS = 30_000; // ambient effects stop this long after the last interaction / data change
const LIFT = 4.5; // isolated floors above slide up by this much and fade out

interface Label {
  el: HTMLElement;
  floorId: string;
  local: Vector3;
  last: string;
  /** Half width / height in px, kept by a ResizeObserver: reading offsetWidth while writing transforms forces a
   * layout per label per frame. */
  hw: number;
  hh: number;
}
interface Tween {
  t0: number;
  dur: number;
  step: (k: number) => void;
}

export interface SceneStats {
  renders: number;
  ms: number; // last frame CPU time
  calls: number;
  triangles: number;
}

export class HouseGL {
  private host: HTMLElement;
  private theme: Theme;
  private renderer!: WebGLRenderer;
  private composer: EffectComposer | null = null;
  private bloom: UnrealBloomPass | null = null;
  private scene = new Scene();
  private camera = new PerspectiveCamera(32, 1, 0.1, 400);
  private controls: OrbitControls;
  private mats: Mats = createMats();
  private hemi = new HemisphereLight(0xffffff, 0xd9dee8, 2);
  private sun = new DirectionalLight(0xffffff, 1.6);
  private built: Built | null = null;
  private dyn: Dyn | null = null;
  private tileMats = new Map<string, MeshStandardMaterial>();
  private draughts = new Map<string, Group>();
  private labels = new Map<string, Label>();
  private labelOf = new WeakMap<HTMLElement, Label>();
  private hostW = 1;
  private hostH = 1;
  private sizer: ResizeObserver | null = null;
  private disposed = false;
  private ray = new Raycaster();
  private floorSel: string | null = null; // null = all floors
  private roofOn = false;
  private raf = 0;
  private dirty = true;
  private tweens = new Set<Tween>();
  private running = new WeakMap<object, Map<string, Tween>>();
  private lastTick = 0;
  private lastPoke = performance.now();
  private animSig = "";
  private visible = true;
  private io: IntersectionObserver;
  private ro: ResizeObserver;
  private reduced: boolean;
  private lowEnd: boolean;
  private live: LiveSnap | null = null;
  private down: { x: number; y: number; t: number } | null = null;
  private onVis = () => this.poke();
  private onWake = () => this.poke();
  readonly stats: SceneStats = { renders: 0, ms: 0, calls: 0, triangles: 0 };
  /** Tap (no drag) on the canvas at client coordinates. */
  onTap: (cx: number, cy: number) => void = () => {};
  onFrame: () => void = () => {};
  /** Zoomed in past the detail threshold (true) or back out (false); fires on change only. */
  onZoom: (zoomed: boolean) => void = () => {};
  private homeDist = 0; // camera distance of the current framing (whole house or isolated floor)
  private baseDist = 0; // distance of the last programmatic framing (home / floor / room focus): detail = zoomed past it
  private zoomedIn = false;
  private userMoved = false; // the user orbited / zoomed since the last framing: resizes keep their view

  constructor(host: HTMLElement, theme: Theme, opts: { reduced?: boolean; lowEnd?: boolean; pageScroll?: boolean } = {}) {
    this.host = host;
    // Embedded in a scrolling page: a plain wheel scrolls the page; pinch (ctrl+wheel) or cmd+wheel zooms.
    // Registered before OrbitControls so it runs first and can switch zoom off for this event.
    if (opts.pageScroll) host.addEventListener("wheel", (e) => (this.controls.enableZoom = e.ctrlKey || e.metaKey), { capture: true, passive: true });
    this.theme = theme;
    this.reduced = !!opts.reduced;
    this.lowEnd = !!opts.lowEnd;
    this.scene.add(this.hemi, this.sun, this.sun.target);
    this.sun.position.set(6, 12, 8);
    this.makeRenderer();
    this.controls = new OrbitControls(this.camera, host);
    this.controls.enableDamping = true;
    this.controls.dampingFactor = 0.12;
    this.controls.maxPolarAngle = Math.PI * 0.47;
    this.controls.minDistance = 4;
    this.controls.screenSpacePanning = true;
    this.controls.addEventListener("change", () => this.invalidate());
    this.controls.addEventListener("start", () => (this.userMoved = true));
    this.applyTheme();
    host.addEventListener("pointerdown", this.pointerDown);
    host.addEventListener("pointerup", this.pointerUp);
    host.addEventListener("wheel", this.onWake, { passive: true });
    this.ro = new ResizeObserver(() => this.resize());
    this.ro.observe(host);
    this.io = new IntersectionObserver((e) => {
      this.visible = e.some((x) => x.isIntersecting);
      if (this.visible) this.invalidate();
    });
    this.io.observe(host);
    document.addEventListener("visibilitychange", this.onVis);
    (host as unknown as { __houseGL: HouseGL }).__houseGL = this; // debug handle (perf measurements)
  }

  // ---------- renderer / theme ----------

  private makeRenderer(): void {
    const dark = this.theme === "dark";
    const useComposer = dark && !this.lowEnd && !this.reduced;
    const r = new WebGLRenderer({ antialias: !useComposer, alpha: true, powerPreference: "high-performance" });
    r.setPixelRatio(Math.min(1.5, window.devicePixelRatio || 1));
    r.outputColorSpace = SRGBColorSpace;
    r.shadowMap.enabled = false;
    r.info.autoReset = false; // count draw calls of the whole frame (scene + bloom passes)
    r.domElement.style.cssText = "position:absolute;inset:0;width:100%;height:100%;display:block;touch-action:none";
    r.domElement.setAttribute("aria-hidden", "true");
    this.host.prepend(r.domElement);
    this.renderer = r;
    if (useComposer) {
      const composer = new EffectComposer(r);
      composer.addPass(new RenderPass(this.scene, this.camera));
      const bloom = new UnrealBloomPass(new Vector2(256, 256), 0.7, 0.5, 0.82);
      const set = bloom.setSize.bind(bloom);
      bloom.setSize = (w: number, h: number) => set(Math.max(1, Math.round(w / 2)), Math.max(1, Math.round(h / 2)));
      // keep the canvas transparent: add the glow to colour only, leave the scene's alpha as rendered (the glow's colour
      // over alpha-0 pixels composites additively onto the page with the premultiplied canvas)
      const bm = (bloom as unknown as { blendMaterial: ShaderMaterial }).blendMaterial;
      bm.blending = CustomBlending;
      bm.blendEquation = AddEquation;
      bm.blendSrc = OneFactor;
      bm.blendDst = OneFactor;
      bm.blendSrcAlpha = ZeroFactor;
      bm.blendDstAlpha = OneFactor;
      composer.addPass(bloom);
      composer.addPass(new OutputPass());
      this.composer = composer;
      this.bloom = bloom;
    }
    this.resize();
  }

  private dropRenderer(): void {
    this.composer?.dispose();
    this.bloom?.dispose();
    this.composer = null;
    this.bloom = null;
    this.renderer.dispose();
    // dispose() keeps the GL context alive until GC; browsers cap live contexts (Safari ~8), so release it now.
    this.renderer.forceContextLoss();
    this.renderer.domElement.remove();
  }

  setTheme(theme: Theme): void {
    if (theme === this.theme) return;
    this.theme = theme;
    this.dropRenderer();
    this.makeRenderer();
    this.applyTheme();
    if (this.live) this.setLive(this.live);
  }

  private applyTheme(): void {
    const dark = this.theme === "dark";
    applyTheme(this.mats, this.theme);
    this.renderer.toneMapping = dark ? ACESFilmicToneMapping : NoToneMapping;
    this.renderer.toneMappingExposure = 1;
    this.hemi.color.set(dark ? 0x8fa8ff : 0xffffff);
    this.hemi.groundColor.set(dark ? 0x0a0c14 : 0xc9d0dc);
    this.hemi.intensity = dark ? 0.9 : 2.1;
    this.sun.color.set(dark ? 0xaac0ff : 0xffffff);
    this.sun.intensity = dark ? 0.8 : 1.5;
    // transparent clear in both presets: the host's stage gradient shows through (no sky box / stars)
    this.scene.background = null;
    this.renderer.setClearColor(0x000000, 0);
    this.scene.fog = dark ? new FogExp2(0x070a14, 0.012) : null;
    if (this.built) {
      this.built.ground.children[0].visible = false; // no ground disc: the card gradient is the ground
    }
    this.applyRoof();
    this.invalidate();
  }

  // ---------- data ----------

  setData(data: HouseResponse): void {
    const keepView = !!this.built;
    this.clearData();
    if (!data.plan || !data.derived) return;
    const built = buildHouse(data, this.mats, (id) => {
      const m = new MeshStandardMaterial({ roughness: 0.9, metalness: 0 });
      m.userData.own = true;
      this.tileMats.set(id, m);
      return m;
    });
    this.built = built;
    this.scene.add(built.root);
    this.dyn = buildDevices(data, this.mats, built.floors, built.cx, built.cz);
    built.root.add(this.dyn.root);
    built.ground.children[0].visible = false;
    if (!keepView) this.home();
    this.layoutFloors(false);
    if (this.live) this.setLive(this.live);
    this.invalidate();
  }

  private clearData(): void {
    if (!this.built) return;
    this.scene.remove(this.built.root);
    if (this.dyn) disposeDyn(this.dyn);
    disposeTree(this.built.root);
    this.mats.shadow.map?.dispose();
    this.mats.shadow.map = null;
    this.tileMats.clear();
    this.draughts.clear();
    this.built = null;
    this.dyn = null;
  }

  /** Default camera: isometric-like three-quarter view from the south-east. */
  home(): void {
    if (!this.built) return;
    const s = this.built.size;
    const { dir, fr } = this.bestView();
    this.homeDist = fr.dist;
    this.baseDist = fr.dist;
    this.userMoved = false;
    this.controls.target.copy(fr.target);
    this.camera.position.copy(fr.target).addScaledVector(dir, fr.dist);
    this.controls.maxDistance = Math.max(s * 4, fr.dist * 1.5); // portrait phones frame from further out
    this.controls.update();
    this.invalidate();
  }

  /**
   * The three-quarter view that shows the house largest in this canvas: the default south-east view, or one turned by
   * up to ±60° (a long house on a portrait phone turns its long side up the screen), and a steeper look-down on tall
   * canvases. Turning costs a little so landscape screens keep the familiar view.
   */
  private bestView(): { dir: Vector3; fr: { target: Vector3; dist: number } } {
    const base = Math.atan2(0.55, 0.56);
    const portrait = (this.camera.aspect || 1) < 0.9;
    const elevations = portrait ? [0.62, 0.9] : [0.62];
    let best: { dir: Vector3; fr: { target: Vector3; dist: number }; score: number } | null = null;
    // landscape canvases keep the familiar south-east three-quarter view; only portrait ones may turn
    for (const dAz of portrait ? [0, -20, 20, -35, 35, -50, 50] : [0]) {
      for (const y of elevations) {
        const az = base + (dAz * Math.PI) / 180;
        const r = Math.hypot(0.55, 0.56);
        const dir = new Vector3(Math.sin(az) * r, y, Math.cos(az) * r).normalize();
        const fr = this.framing(dir);
        const score = fr.dist * (1 + Math.abs(dAz) / 600 + (y - 0.62) * 0.06);
        if (!best || score < best.score) best = { dir, fr, score };
      }
    }
    return best!;
  }

  /**
   * Camera target + distance that fit what is shown (selected floor, or the whole house with the roof) into the canvas
   * for the given view direction: every sampled vertex lands inside `fill` of the half-width and
   * half-height, so portrait phones get a house that fills the width instead of a fixed-size one.
   */
  private framing(dir: Vector3): { target: Vector3; dist: number } {
    // sample the mesh vertices of what is shown (selected floor, or all floors + roof), at resting heights
    const pts: Vector3[] = [];
    const box = new Box3();
    const b = this.built;
    const collect = (root: Object3D, dy: number) => {
      root.updateWorldMatrix(true, true);
      root.traverse((o) => {
        const m = o as Mesh;
        const pos = m.isMesh ? m.geometry?.attributes.position : undefined;
        if (!pos) return;
        const step = Math.max(1, Math.floor(pos.count / 1500));
        for (let i = 0; i < pos.count; i += step) {
          const v = new Vector3().fromBufferAttribute(pos, i).applyMatrix4(m.matrixWorld);
          v.y += dy;
          pts.push(v);
          box.expandByPoint(v);
        }
      });
    };
    if (b) {
      for (const f of this.floorSel ? b.floors.filter((x) => x.id === this.floorSel) : b.floors) collect(f.group, f.baseY - f.group.position.y);
      if (!this.floorSel && b.roof?.visible) collect(b.roof, 0);
    }
    if (!pts.length) for (const c of [-5, 5]) pts.push(new Vector3(c, 0, c), new Vector3(-c, 3, c));
    if (box.isEmpty()) box.setFromPoints(pts);
    const c = box.getCenter(new Vector3());
    const target = new Vector3(c.x, this.focusY(), c.z);
    const back = dir.clone().normalize();
    const right = new Vector3(0, 1, 0).cross(back).normalize();
    const up = back.clone().cross(right);
    const aspect = this.camera.aspect || 1;
    const fill = aspect < 0.9 ? 0.94 : 0.88; // share of the half-width / half-height the house may use
    const tv = Math.tan(((this.camera.fov / 2) * Math.PI) / 180) * fill;
    const th = tv * aspect;
    let dist = 0;
    const p = new Vector3();
    for (const q of pts) {
      p.copy(q).sub(target);
      const z = p.dot(back);
      dist = Math.max(dist, z + Math.abs(p.dot(right)) / th, z + Math.abs(p.dot(up)) / tv);
    }
    return { target, dist };
  }

  private focusY(): number {
    const f = this.floorSel ? this.built?.floors.find((x) => x.id === this.floorSel) : null;
    return f ? f.baseY + 0.6 : ((this.built?.floors.at(-1)?.baseY ?? 0) + 1) / 2;
  }

  setLive(s: LiveSnap): void {
    this.live = s;
    if (!this.built || !this.dyn) return;
    const dark = this.theme === "dark";
    for (const [id, m] of this.tileMats) {
      const css = s.tiles.get(id);
      const c = cssColor(css) ?? new Color(dark ? "#2a3142" : "#eceef2");
      if (dark) {
        // dark stops are already night colours: lit base + a soft self-glow of the same tint
        m.color.copy(c);
        m.emissive.copy(c);
        m.emissiveIntensity = css ? 0.55 : 0.1;
      } else {
        m.color.copy(c);
        m.emissive.set(0x000000);
      }
    }
    // windows: swing open (cyan) + draught while the room heats
    for (const f of this.built.floors) {
      for (const w of f.windows) {
        const open = s.windows.get(w.id) ?? false;
        w.pane.material = open ? this.mats.glassOpen : this.mats.glass;
        const base = (w.hinge.userData.base as number | undefined) ?? w.hinge.rotation.y;
        w.hinge.userData.base = base;
        const sign = w.normal.dot(new Vector3(Math.sin(base), 0, Math.cos(base))) > 0 ? -1 : 1;
        this.tweenTo(w.hinge.rotation, "y", base + (open ? sign * 0.95 : 0), 450);
        this.draught(f, w.id, s.draught.has(w.id));
      }
      for (const d of f.doors) {
        const k = s.doors.get(d.id) ?? 0;
        if (d.garage) {
          const sc = Math.max(0.08, 1 - k);
          this.tweenTo(d.garage.scale, "y", sc, 900);
          this.tweenTo(d.garage.position, "y", d.height - (d.height * sc) / 2, 900);
        } else if (d.leaf) {
          const base = d.leaf.userData.rotY as number;
          this.tweenTo(d.leaf.rotation, "y", base - k * 1.4, 500);
        }
      }
    }
    applyDevices(this.dyn, s, { mats: this.mats, roomCenter: (fid) => this.roomCenterOf(fid) }, this.built.floors);
    this.layoutLines();
    // re-arm the ambient effects only when what animates changed (sensor ticks must not keep the loop alive)
    const sig = `${this.dyn.animated}|${this.dyn.root.userData.key}|${[...s.draught].join(",")}`;
    if (sig !== this.animSig) {
      this.animSig = sig;
      this.poke();
    }
    this.invalidate();
  }

  private roomCenterOf(floorId: string): Vector3 | null {
    const f = this.built?.floors.find((x) => x.id === floorId);
    if (!f) return null;
    const pts = [...f.labelAt.values()];
    if (!pts.length) return null;
    return pts.reduce((a, b) => a.add(b), new Vector3()).multiplyScalar(1 / pts.length);
  }

  private draught(f: FloorObj, id: string, on: boolean): void {
    let g = this.draughts.get(id);
    if (!on) {
      if (g) g.visible = false;
      return;
    }
    const w = f.windows.find((x) => x.id === id);
    if (!w) return;
    if (!g) {
      g = new Group();
      const geo = new PlaneGeometry(0.7, 0.025);
      for (let i = 0; i < 3; i++) {
        const m = new Mesh(geo, this.mats.draught);
        m.position.set(0, (i - 1) * 0.22, 0);
        m.userData.phase = i / 3;
        g.add(m);
      }
      g.position.copy(w.center).addScaledVector(w.normal, -0.6);
      g.rotation.y = Math.atan2(w.normal.x, w.normal.z) + Math.PI / 2;
      g.userData = { draught: true, base: g.position.clone(), n: w.normal.clone() };
      f.group.add(g);
      this.draughts.set(id, g);
    }
    g.visible = true;
  }

  // ---------- floors / roof ----------

  /** Isolate one floor (`null` = whole house). Floors above slide up and fade out. */
  setFloor(id: string | null): void {
    if (id === this.floorSel) return;
    this.floorSel = id;
    this.layoutFloors(true);
    // keep the viewing direction, re-centre on the floor and re-frame
    const t0 = this.controls.target.clone();
    const off0 = this.camera.position.clone().sub(t0);
    const fr = this.framing(off0);
    const t1 = fr.target;
    const off1 = off0.clone().setLength(fr.dist);
    this.homeDist = fr.dist;
    this.baseDist = fr.dist;
    this.controls.maxDistance = Math.max(this.controls.maxDistance, fr.dist * 1.5);
    this.tween(500, (e) => {
      this.controls.target.lerpVectors(t0, t1, e);
      this.camera.position.copy(this.controls.target).add(new Vector3().lerpVectors(off0, off1, e));
    });
  }

  setRoof(on: boolean): void {
    this.roofOn = on;
    this.applyRoof();
    this.invalidate();
  }

  private applyRoof(): void {
    const roof = this.built?.roof;
    if (roof) roof.visible = this.roofOn && this.floorSel === null;
  }

  private layoutFloors(animate: boolean): void {
    if (!this.built) return;
    const sel = this.floorSel ? this.built.floors.find((f) => f.id === this.floorSel) : null;
    for (const f of this.built.floors) {
      const above = !!sel && f.level > sel.level;
      const y = f.baseY + (above ? LIFT : 0);
      f.group.userData.above = above;
      if (!above) f.group.visible = true;
      const done = () => {
        f.group.visible = !f.group.userData.above;
      };
      if (animate && !this.reduced) {
        f.group.visible = true;
        this.tweenTo(f.group.position, "y", y, 500, done);
      } else {
        f.group.position.y = y;
        done();
      }
    }
    this.applyRoof();
    this.layoutLines();
    this.invalidate();
  }

  /** Energy lines live in world space: hide the ones that end on a hidden floor. */
  private layoutLines(): void {
    if (!this.dyn || !this.built) return;
    const sel = this.floorSel ? this.built.floors.find((f) => f.id === this.floorSel) : null;
    for (const l of this.dyn.lines) l.mesh.visible = !sel || (l.mesh.userData.floorY as number) < sel.baseY + sel.height;
  }

  // ---------- tweens / loop ----------

  private tween(dur: number, step: (k: number) => void, done?: () => void): void {
    if (this.reduced) {
      step(1);
      done?.();
      this.invalidate();
      return;
    }
    const t0 = performance.now();
    const tw: Tween = {
      t0,
      dur,
      step: (k) => {
        step(k < 1 ? 1 - (1 - k) ** 3 : 1);
        if (k >= 1) {
          this.tweens.delete(tw);
          done?.();
        }
      },
    };
    this.tweens.add(tw);
    this.invalidate();
  }

  /** Tween one numeric property; a new tween of the same property replaces the running one. */
  private tweenTo(obj: object, key: string, to: number, dur: number, done?: () => void): void {
    const o = obj as Record<string, number>;
    let byKey = this.running.get(obj);
    if (!byKey) this.running.set(obj, (byKey = new Map()));
    const prev = byKey.get(key);
    if (prev) this.tweens.delete(prev);
    byKey.delete(key);
    const from = o[key];
    if (Math.abs(from - to) < 1e-4) {
      done?.();
      return;
    }
    this.tween(
      dur,
      (e) => (o[key] = from + (to - from) * e),
      () => {
        byKey.delete(key);
        done?.();
      },
    );
    byKey.set(key, [...this.tweens].at(-1)!);
  }

  invalidate(): void {
    this.dirty = true;
    if (!this.raf && !this.disposed) this.raf = requestAnimationFrame(this.frame);
  }

  /** Something changed that the user cares about: (re)arm the ambient effects for another 30 s. */
  poke(): void {
    this.lastPoke = performance.now();
    if (this.ambientOn()) this.invalidate();
  }

  /** Ambient effects run only while something animates, the canvas is on screen, the tab is visible, motion is allowed
   * and there was an interaction / data change in the last 30 s. */
  private ambientOn(): boolean {
    return (
      !!this.dyn?.animated && this.visible && document.visibilityState === "visible" && !this.reduced && performance.now() - this.lastPoke < AMBIENT_IDLE_MS
    );
  }

  private frame = (now: number) => {
    this.raf = 0;
    if (this.disposed) return;
    const moving = this.controls.update();
    for (const tw of [...this.tweens]) tw.step(Math.min(1, (now - tw.t0) / tw.dur));
    const ambient = this.ambientOn();
    if (ambient && now - this.lastTick >= AMBIENT_MS) {
      this.lastTick = now;
      this.tickAmbient(now / 1000);
      this.dirty = true;
    }
    if (this.dirty || moving || this.tweens.size) this.render();
    // One loop only: controls.update() / tweens may already have re-armed it through invalidate() (a second request
    // here would double the loops every frame while the camera moves, and dispose() cancels only the last id).
    if ((moving || this.tweens.size || ambient) && !this.raf) this.raf = requestAnimationFrame(this.frame);
  };

  private tickAmbient(t: number): void {
    if (this.dyn) tickDevices(this.dyn, t);
    for (const g of this.draughts.values()) {
      if (!g.visible) continue;
      const base = g.userData.base as Vector3;
      const n = g.userData.n as Vector3;
      const k = (t * 0.8) % 1;
      g.position.copy(base).addScaledVector(n, -0.5 * k);
      g.children.forEach((c, i) => (c.scale.x = 0.5 + ((k + i / 3) % 1) * 0.7));
    }
  }

  private render(): void {
    const t0 = performance.now();
    this.dirty = false;
    this.cutaway();
    this.renderer.info.reset();
    if (this.composer) this.composer.render();
    else this.renderer.render(this.scene, this.camera);
    this.stats.renders++;
    this.stats.calls = this.renderer.info.render.calls;
    this.stats.triangles = this.renderer.info.render.triangles;
    this.placeLabels();
    this.checkZoom();
    this.stats.ms = performance.now() - t0;
    this.onFrame();
  }

  /** Level of detail: the user zooming in past ~0.6× the last framing shows everything; back out past 0.7×
   * (hysteresis). Programmatic moves (room focus) re-base, so focusing a room never floods the scene. */
  private checkZoom(): void {
    if (!this.baseDist) return;
    const k = this.camera.position.distanceTo(this.controls.target) / this.baseDist;
    const z = this.zoomedIn ? k < 0.7 : k < 0.6;
    if (z !== this.zoomedIn) {
      this.zoomedIn = z;
      queueMicrotask(() => this.onZoom(z));
    }
  }

  /** Hide exterior wall buckets that face the camera so the rooms stay visible from any orbit angle. */
  private cutaway(): void {
    if (!this.built) return;
    const v = new Vector3().subVectors(this.camera.position, this.controls.target).setY(0).normalize();
    for (const f of this.built.floors) for (const b of f.buckets) b.mesh.visible = b.normal.dot(v) < 0.3;
  }

  private resize(): void {
    const w = Math.max(1, this.host.clientWidth);
    const h = Math.max(1, this.host.clientHeight);
    // cached for the per-frame label pass (reading layout there would force a reflow every frame)
    this.hostW = w;
    this.hostH = h;
    this.renderer.setSize(w, h, false);
    this.composer?.setSize(w, h);
    this.composer?.setPixelRatio(Math.min(1.5, window.devicePixelRatio || 1));
    this.camera.aspect = w / h;
    this.camera.updateProjectionMatrix();
    if (this.built && !this.userMoved && !this.tweens.size) this.home();
    this.invalidate();
  }

  // ---------- labels ----------

  /** Keep `el` over a floor-local point; only `transform` is written, and only when it changes. */
  bindLabel(key: string, el: HTMLElement | null, floorId: string, local: Vector3): void {
    const prev = this.labels.get(key);
    if (prev && prev.el !== el) this.sizer?.unobserve(prev.el);
    if (!el) {
      this.labels.delete(key);
      return;
    }
    const l: Label = { el, floorId, local, last: "", hw: prev?.el === el ? prev.hw : el.offsetWidth / 2, hh: prev?.el === el ? prev.hh : el.offsetHeight / 2 };
    this.labels.set(key, l);
    this.labelOf.set(el, l);
    if (typeof ResizeObserver !== "undefined") {
      this.sizer ??= new ResizeObserver((entries) => {
        for (const e of entries) {
          const lb = this.labelOf.get(e.target as HTMLElement);
          if (!lb) continue;
          const b = e.borderBoxSize?.[0];
          lb.hw = (b ? b.inlineSize : (e.target as HTMLElement).offsetWidth) / 2;
          lb.hh = (b ? b.blockSize : (e.target as HTMLElement).offsetHeight) / 2;
        }
        this.invalidate();
      });
      this.sizer.observe(el);
    }
    this.invalidate();
  }

  /** Floor-local label anchors of the rooms. */
  roomAnchor(roomId: string): { floorId: string; local: Vector3 } | null {
    for (const f of this.built?.floors ?? []) {
      const p = f.labelAt.get(roomId);
      if (p) return { floorId: f.id, local: p };
    }
    return null;
  }
  emitterAnchor(id: string): { floorId: string; local: Vector3 } | null {
    const e = this.dyn?.emitters.find((x) => x.id === id);
    return e
      ? {
          floorId: e.floorId,
          local: e.at.clone().setY(e.kind === "ac" ? e.at.y + 0.45 : e.kind === "radiator" ? 1.05 : e.kind === "wall_heating" ? e.at.y + 0.2 : 0.35),
        }
      : null;
  }
  equipmentAnchor(id: string): { floorId: string; local: Vector3 } | null {
    const q = this.dyn?.equipment.find((x) => x.id === id);
    return q ? { floorId: q.floorId, local: q.group.position.clone().setY(q.height + 0.25) } : null;
  }
  deviceAnchor(entityId: string): { floorId: string; local: Vector3 } | null {
    const o = this.dyn?.devices.get(entityId);
    if (o) return { floorId: o.floorId, local: o.group.position.clone().add(new Vector3(0, 0.32, 0)) };
    for (const f of this.built?.floors ?? [])
      for (const d of f.doors) {
        const m = d.garage ?? d.leaf;
        if (d.entityId === entityId && m) return { floorId: f.id, local: m.position.clone().setY(d.height + 0.3) };
      }
    return null;
  }

  private placeLabels(): void {
    if (!this.built) return;
    const w = this.hostW;
    const h = this.hostH;
    const v = new Vector3();
    const sel = this.floorSel ? this.built.floors.find((f) => f.id === this.floorSel) : null;
    const toScreen = (p: Vector3): [number, number] | null => {
      v.copy(p).project(this.camera);
      if (!(v.z < 1 && Math.abs(v.x) < 1.2 && Math.abs(v.y) < 1.2)) return null;
      return [Math.round(((v.x + 1) / 2) * w * 2) / 2, Math.round(((1 - v.y) / 2) * h * 2) / 2];
    };
    // whole-house view: slabs of the floors above hide the labels of the floors below
    const covers = sel ? [] : this.built.floors.filter((f) => f.slab && f.group.visible && !f.group.userData.above);
    const camPos = this.camera.position;
    const occluded = (f: FloorObj, world: Vector3): boolean => {
      const above = covers.filter((c) => c.baseY > f.baseY);
      if (!above.length) return false;
      const dir = world.clone().sub(camPos);
      const dist = dir.length();
      this.ray.set(camPos, dir.normalize());
      this.ray.far = dist;
      return above.some((c) => (c.slab!.updateWorldMatrix(true, false), this.ray.intersectObject(c.slab!, false).length > 0));
    };
    // pass 1: anchor positions; device bodies and badges are obstacles the room pills move away from
    const pos = new Map<Label, [number, number]>();
    const obstacles: [number, number, number][] = []; // x, y, clearance radius (px)
    for (const l of this.labels.values()) {
      const f = this.built.floors.find((x) => x.id === l.floorId);
      // whole-house view: room pills only (device badges of two floors would pile up)
      // `data-off`: collapsed by the overlay (narrow screens fold a room's badges into a count on its pill)
      const shown =
        f &&
        f.group.visible &&
        !f.group.userData.above &&
        l.el.dataset.off === undefined &&
        (!sel ? !l.el.dataset.badge : f.id === sel.id || l.el.dataset.always === "1");
      if (!f || !shown) continue;
      const world = l.local.clone();
      world.y += f.group.position.y;
      if (!sel && occluded(f, world)) continue;
      const p = toScreen(world);
      if (!p) continue;
      pos.set(l, p);
      if (l.el.dataset.badge) obstacles.push([p[0], p[1], 14]);
    }
    for (const o of this.dyn?.devices.values() ?? []) {
      const f = this.built.floors.find((x) => x.id === o.floorId);
      if (!f || !f.group.visible || f.group.userData.above || !o.group.visible || (sel && f.id !== sel.id)) continue;
      const world = o.group.position.clone();
      world.y += f.group.position.y;
      if (!sel && occluded(f, world)) continue;
      const p = toScreen(world);
      if (!p) continue;
      // rings / pulses spread ~1 m around routers and motion sensors; other bodies are small
      const q = toScreen(
        world.addScaledVector(
          this.camera.up.clone().cross(world.clone().sub(this.camera.position)).normalize(),
          o.glyph === "router" || o.glyph === "motion" ? 1 : 0.15,
        ),
      );
      obstacles.push([p[0], p[1], q ? Math.max(8, Math.hypot(q[0] - p[0], q[1] - p[1])) : 10]);
    }
    // pass 2: write transforms. A room pill sitting on a device (rings, badge) or on another pill slides to the nearest
    // free spot within 30–84 px (straight moves first, then diagonals); if none is free it stays on its anchor.
    const placed: [number, number, number, number][] = []; // pill rects: cx, cy, half w, half h
    const free = (x: number, y: number, hw: number, hh: number) =>
      obstacles.every(([ox, oy, r]) => Math.abs(ox - x) > hw + r || Math.abs(oy - y) > hh + r) &&
      placed.every(([px, py, pw, ph]) => Math.abs(px - x) > hw + pw + 4 || Math.abs(py - y) > hh + ph + 4);
    // rooms that need a look claim space first, then rooms with a reading, then name-only rooms; device badges last
    const rank = (l: Label) => (l.el.dataset.room === undefined ? 9 : Number(l.el.dataset.prio ?? 1));
    const ordered = [...this.labels.values()].sort((a, b) => rank(a) - rank(b));
    for (const l of ordered) {
      const p = pos.get(l);
      let css = "hide";
      if (p) {
        let [x, y] = p;
        if (l.el.dataset.room !== undefined) {
          const { hw, hh } = l;
          // keep the pill inside the canvas; small canvases allow smaller moves (pills would drift off their rooms)
          const cx = (px: number) => (w > 2 * hw + 8 ? Math.min(w - hw - 4, Math.max(hw + 4, px)) : px);
          const maxD = Math.min(84, Math.max(30, w * 0.08));
          x = cx(x);
          let found = false;
          search: for (let d = 0; d <= maxD; d += 6) {
            for (const [dx, dy] of d
              ? [
                  [0, -d],
                  [0, d],
                  [d, 0],
                  [-d, 0],
                  [d, -d],
                  [-d, -d],
                  [d, d],
                  [-d, d],
                ]
              : [[0, 0]]) {
              if (free(cx(x + dx), y + dy, hw, hh)) {
                x = cx(x + dx);
                y += dy;
                found = true;
                break search;
              }
            }
          }
          // no free spot: a lower-priority pill gives way (the top-priority ones stay on their anchor)
          if (!found && rank(l) > 0) {
            css = "hide";
            if (css !== l.last) {
              l.last = css;
              l.el.style.visibility = "hidden";
            }
            continue;
          }
          placed.push([x, y, hw, hh]);
        }
        css = `translate3d(${x}px, ${y}px, 0) translate(-50%, -50%)`;
      }
      if (css === l.last) continue;
      l.last = css;
      if (css === "hide") l.el.style.visibility = "hidden";
      else {
        l.el.style.visibility = "";
        l.el.style.transform = css;
      }
    }
  }

  // ---------- picking ----------

  private pointerDown = (e: PointerEvent) => {
    this.poke();
    this.down = { x: e.clientX, y: e.clientY, t: performance.now() };
  };
  private pointerUp = (e: PointerEvent) => {
    const d = this.down;
    this.down = null;
    if (!d || Math.hypot(e.clientX - d.x, e.clientY - d.y) > 6 || performance.now() - d.t > 600) return;
    if (e.target !== this.renderer.domElement && e.target !== this.host) return; // OrbitControls captures the pointer on the host
    this.onTap(e.clientX, e.clientY);
  };

  private ndc(cx: number, cy: number): Vector2 {
    const r = this.host.getBoundingClientRect();
    return new Vector2(((cx - r.left) / r.width) * 2 - 1, -((cy - r.top) / r.height) * 2 + 1);
  }

  pick(cx: number, cy: number): Pick | null {
    if (!this.built || !this.dyn) return null;
    const r = this.host.getBoundingClientRect();
    // devices first, by screen distance (small targets)
    let best: { id: string; fid: string; d: number } | null = null;
    const v = new Vector3();
    for (const o of this.dyn.devices.values()) {
      const f = this.built.floors.find((x) => x.id === o.floorId);
      if (!f?.group.visible || f.group.userData.above || !o.group.visible) continue;
      o.group.getWorldPosition(v).project(this.camera);
      const sx = r.left + ((v.x + 1) / 2) * r.width;
      const sy = r.top + ((1 - v.y) / 2) * r.height;
      const dd = Math.hypot(sx - cx, sy - cy);
      if (dd < 22 && (!best || dd < best.d)) best = { id: o.entityId, fid: o.floorId, d: dd };
    }
    if (best) return { kind: "device", entityId: best.id, floorId: best.fid };
    const ray = new Raycaster();
    ray.setFromCamera(this.ndc(cx, cy), this.camera);
    const tiles: Object3D[] = [];
    for (const f of this.built.floors) {
      if (!f.group.visible || f.group.userData.above) continue;
      tiles.push(...f.tiles.values());
      for (const d of f.doors) if (d.entityId) tiles.push(...(d.garage ? [d.garage] : (d.leaf?.children ?? [])));
    }
    // emitters on walls and plant equipment (underfloor / mats are picked as their room)
    const things: Object3D[] = [];
    const shown = (fid: string) => {
      const f = this.built?.floors.find((x) => x.id === fid);
      return !!f?.group.visible && !f.group.userData.above;
    };
    for (const e of this.dyn.emitters) if (e.mesh.visible && e.kind !== "underfloor" && e.kind !== "mat" && shown(e.floorId)) things.push(e.mesh);
    for (const q of this.dyn.equipment) if (q.group.visible && shown(q.floorId)) things.push(q.body);
    const th = ray.intersectObjects(things, false)[0];
    const hit = ray.intersectObjects(tiles, false)[0];
    if (th && (!hit || th.distance <= hit.distance + 0.05)) {
      const u = th.object.userData;
      if (u.emitterId) return { kind: "emitter", id: u.emitterId as string, floorId: u.floorId as string };
      if (u.equipId) return { kind: "equipment", id: u.equipId as string, floorId: u.floorId as string };
    }
    if (hit && !hit.object.userData.roomId) {
      const f = this.built.floors.find((x) => x.doors.some((d) => d.garage === hit.object || d.leaf?.children.includes(hit.object)));
      const d = f?.doors.find((x) => x.garage === hit.object || x.leaf?.children.includes(hit.object));
      if (f && d?.entityId) return { kind: "device", entityId: d.entityId, floorId: f.id };
    }
    if (hit) return { kind: "room", roomId: hit.object.userData.roomId as string, floorId: hit.object.userData.floorId as string };
    return null;
  }

  /** Plan point under the pointer on a floor (selected floor, else the hit floor / ground floor). */
  floorPoint(cx: number, cy: number, floorId?: string): { floorId: string; x: number; y: number } | null {
    if (!this.built) return null;
    const ray = new Raycaster();
    ray.setFromCamera(this.ndc(cx, cy), this.camera);
    let f = floorId ? this.built.floors.find((x) => x.id === floorId) : undefined;
    if (!f) {
      const p = this.pick(cx, cy);
      const id = p && p.kind === "room" ? p.floorId : this.floorSel;
      f = this.built.floors.find((x) => x.id === id) ?? this.built.floors[0];
    }
    if (!f) return null;
    const hit = new Vector3();
    if (!ray.ray.intersectPlane(new Plane(new Vector3(0, 1, 0), -f.group.position.y), hit)) return null;
    return { floorId: f.id, x: +(hit.x + this.built.cx).toFixed(2), y: +(hit.z + this.built.cz).toFixed(2) };
  }

  /** Screen angle (degrees clockwise from screen-up) of north for the current orbit. */
  northScreenDeg(northDeg: number): number {
    const f = new Vector3().subVectors(this.controls.target, this.camera.position).setY(0).normalize();
    const th = (northDeg * Math.PI) / 180;
    const nx = -Math.sin(th);
    const nz = -Math.cos(th);
    return (Math.atan2(nx * -f.z + nz * f.x, nx * f.x + nz * f.z) * 180) / Math.PI;
  }

  /** Ease the camera towards a room (keeps the viewing direction, moves in). */
  /** `sx` / `sy`: where the room should land, in px from the canvas centre (negative = left / up), so a card
   * covering part of the canvas does not hide it. */
  focusRoom(roomId: string, sx = 0, sy = 0): void {
    const a = this.roomAnchor(roomId);
    const f = a && this.built?.floors.find((x) => x.id === a.floorId);
    if (!a || !f) return;
    const tile = f.tiles.get(roomId);
    tile?.geometry.computeBoundingSphere();
    const sph = tile?.geometry.boundingSphere;
    const to = (sph ? sph.center.clone() : a.local.clone()).setY(f.baseY + 0.4);
    const from = this.controls.target.clone();
    const off0 = this.camera.position.clone().sub(from);
    // frame the whole room with margin (walls ~3 m high included), never closer than that
    const r = Math.max(4, (sph?.radius ?? 3) + 2);
    const fit = r / Math.sin(((this.camera.fov / 2) * Math.PI) / 180) / Math.min(1, this.camera.aspect * 0.9);
    // stay in context: never closer than ~60 % of the whole-house framing
    const dist = Math.max(this.controls.minDistance + 2, this.homeDist * 0.6, Math.min(off0.length(), fit));
    this.baseDist = dist;
    const off1 = off0.clone().setLength(dist);
    if (sx || sy) {
      const back = off1.clone().normalize();
      const right = new Vector3(0, 1, 0).cross(back).normalize();
      const up = back.clone().cross(right);
      const wpp = (2 * dist * Math.tan(((this.camera.fov / 2) * Math.PI) / 180)) / Math.max(1, this.hostH);
      to.addScaledVector(right, -sx * wpp).addScaledVector(up, sy * wpp);
    }
    this.tween(600, (e) => {
      this.controls.target.lerpVectors(from, to, e);
      this.camera.position.copy(this.controls.target).add(new Vector3().lerpVectors(off0, off1, e));
    });
  }

  dispose(): void {
    this.disposed = true;
    this.sizer?.disconnect();
    this.sizer = null;
    cancelAnimationFrame(this.raf);
    this.io.disconnect();
    this.ro.disconnect();
    document.removeEventListener("visibilitychange", this.onVis);
    this.host.removeEventListener("pointerdown", this.pointerDown);
    this.host.removeEventListener("pointerup", this.pointerUp);
    this.host.removeEventListener("wheel", this.onWake);
    this.controls.dispose();
    this.clearData();
    disposeMats(this.mats);
    this.dropRenderer();
  }
}

/** three's Color does not parse oklab(): convert the tempColor() strings by hand. */
function cssColor(css: string | undefined): Color | null {
  if (!css) return null;
  const m = /^oklab\(\s*([\d.+-]+)\s+([\d.+-]+)\s+([\d.+-]+)\s*\)$/.exec(css);
  return m ? oklabToColor(+m[1], +m[2], +m[3]) : new Color(css);
}
