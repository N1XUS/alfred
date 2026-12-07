// Which house renderer a device gets: WebGL 3D only with WebGL, no reduced-motion preference and not a low-end device
// (≤ 2 cores or ≤ 2 GB); everything else gets the SVG HouseScene. Browser-only: call from a clientEffect / handler.
export function webglTier(): "3d" | "svg" {
  if (matchMedia("(prefers-reduced-motion: reduce)").matches) return "svg";
  const nav = navigator as Navigator & { deviceMemory?: number };
  if ((nav.hardwareConcurrency ?? 8) <= 2 || (nav.deviceMemory ?? 8) <= 2) return "svg";
  try {
    const c = document.createElement("canvas");
    const ctx = c.getContext("webgl2") ?? c.getContext("webgl");
    if (!ctx) return "svg";
    (ctx as WebGLRenderingContext).getExtension("WEBGL_lose_context")?.loseContext();
    return "3d";
  } catch {
    return "svg";
  }
}
