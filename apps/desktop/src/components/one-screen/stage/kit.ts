/**
 * Toolkit for the one-screen stage: brand colors, timing (critically damped values, easing, curves), the
 * chip geometry every icon is built from, and the textures printed on the chips.
 *
 * Geometry and textures are made once and shared (module caches) while a stage is on screen. Scenes hold
 * them with retainStageResources(); they are released a tick after the last scene goes, so StrictMode's
 * replayed effects (unmount, mount again at once) never dispose something still in use.
 */
import { CanvasTexture, ExtrudeGeometry, MathUtils, SRGBColorSpace, Shape, Vector3, type BufferAttribute } from "three";
import { svgDataUrl } from "@/lib/glyphs";

/** Brand colors (src/app/globals.css) as plain hex for materials. */
export const COLOR = {
  ink: "#0f1729",
  page: "#f6f7f9",
  data: "#2563eb",
  ai: "#7c3aed",
  aiShade: "#f5f3ff",
  white: "#ffffff",
  /** An empty, not-yet-connected vault (and a vault hidden from an AI): light grey rims, grey core. */
  ghostRim: "#c9ced6",
  ghostCore: "#b8bfca",
  work: "#0d9488",
  startup: "#ea580c",
  personal: "#0ea5e9",
} as const;

/** The logo's platter strokes fade with depth — ink at 1 / 0.66 / 0.4 over the page — as opaque colors. */
export const RIM_INK = ["#0f1729", "#5e6370", "#9a9da6"] as const;

/**
 * The rims are rings of cubies: a soft light-slate body — lit by the studio, its grooves read as soft
 * shadows rather than a black outline — with a sticker on each outer face, in the logo ball's sticker
 * colors (components/brand/marks-logo.ts).
 */
export const CUBE = { body: "#c3cad5" } as const;

/* ---------------------------------------------------------------------------
 * Timing
 * ------------------------------------------------------------------------- */

export const clamp01 = (t: number) => Math.min(1, Math.max(0, t));
export const smoothstep = (edge0: number, edge1: number, x: number) => {
  const t = clamp01((x - edge0) / (edge1 - edge0));
  return t * t * (3 - 2 * t);
};
export const easeInOutCubic = (t: number) => (t < 0.5 ? 4 * t * t * t : 1 - (-2 * t + 2) ** 3 / 2);

/** Exponential approach for colors and opacities: frame-rate independent. */
export function approach(current: number, target: number, lambda: number, dt: number): number {
  return MathUtils.damp(current, target, lambda, dt);
}

/**
 * A critically damped value (Unity's SmoothDamp): eases out, never overshoots, and keeps its velocity
 * when the target changes mid-flight, so stepping quickly bends a move instead of jerking it. smoothTime is
 * not a duration: 0.42 reaches 95 % in about 1 s.
 */
export class Smooth {
  value: number;
  private velocity = 0;

  constructor(value: number) {
    this.value = value;
  }

  to(target: number, smoothTime: number, dt: number): number {
    const omega = 2 / Math.max(0.0001, smoothTime);
    const x = omega * dt;
    const decay = 1 / (1 + x + 0.48 * x * x + 0.235 * x * x * x);
    const change = this.value - target;
    const temp = (this.velocity + omega * change) * dt;
    this.velocity = (this.velocity - omega * temp) * decay;
    this.value = target + (change + temp) * decay;
    return this.value;
  }

  snap(value: number) {
    this.value = value;
    this.velocity = 0;
  }
}

/**
 * Two Smooths in series: a true S-curve — it starts gently, peaks mid-way and settles without a jolt.
 * Used for the camera, where a single damper's instant start reads as a lurch.
 */
export class Smooth2 {
  private readonly lead: Smooth;
  private readonly follow: Smooth;

  constructor(value: number) {
    this.lead = new Smooth(value);
    this.follow = new Smooth(value);
  }

  get value() {
    return this.follow.value;
  }

  to(target: number, smoothTime: number, dt: number): number {
    return this.follow.to(this.lead.to(target, smoothTime, dt), smoothTime, dt);
  }

  snap(value: number) {
    this.lead.snap(value);
    this.follow.snap(value);
  }
}

/** A point on the quadratic Bézier a → c → b at t. */
export function bezier(out: Vector3, a: Vector3, c: Vector3, b: Vector3, t: number): Vector3 {
  const u = 1 - t;
  return out
    .copy(a)
    .multiplyScalar(u * u)
    .addScaledVector(c, 2 * u * t)
    .addScaledVector(b, t * t);
}

/* ---------------------------------------------------------------------------
 * Chips: every icon is a small lit chip with its mark printed on the face
 * ------------------------------------------------------------------------- */

/** Chips are built at this size (square edge / disc diameter) and scaled per step. */
export const CHIP_SIZE = 0.5;
/** How much of the face the mark covers — the 2D app-icon tiles' proportion (mark-render tileScale). */
const MARK_SCALE = 0.64;
const TEXTURE_PX = 256;

export function roundedSquare(edge: number, radius: number): Shape {
  const h = edge / 2;
  const s = new Shape();
  s.moveTo(-h + radius, -h);
  s.lineTo(h - radius, -h);
  s.quadraticCurveTo(h, -h, h, -h + radius);
  s.lineTo(h, h - radius);
  s.quadraticCurveTo(h, h, h - radius, h);
  s.lineTo(-h + radius, h);
  s.quadraticCurveTo(-h, h, -h, h - radius);
  s.lineTo(-h, -h + radius);
  s.quadraticCurveTo(-h, -h, -h + radius, -h);
  return s;
}

function disc(diameter: number): Shape {
  const s = new Shape();
  s.absarc(0, 0, diameter / 2, 0, Math.PI * 2, false);
  return s;
}

/**
 * A thin bevelled slab. Group 0 is the front and back faces, with UVs remapped to 0…1 so the mark texture
 * fills the face; group 1 is the bevelled sides.
 */
function slab(shape: Shape, depth: number, bevel: number): ExtrudeGeometry {
  const geometry = new ExtrudeGeometry(shape, {
    depth,
    bevelEnabled: true,
    bevelThickness: bevel,
    bevelSize: bevel,
    bevelSegments: 4,
    curveSegments: 14,
  });
  geometry.center();
  const uv = geometry.getAttribute("uv") as BufferAttribute;
  for (let i = 0; i < uv.count; i++) uv.setXY(i, uv.getX(i) / CHIP_SIZE + 0.5, uv.getY(i) / CHIP_SIZE + 0.5);
  uv.needsUpdate = true;
  return geometry;
}

let squareChip: ExtrudeGeometry | null = null;
let roundChip: ExtrudeGeometry | null = null;

/** App-icon slab for the person's accounts: corner radius 11/48 like the 2D tiles, about 14 % thick. */
export function squareChipGeometry(): ExtrudeGeometry {
  squareChip ??= slab(roundedSquare(CHIP_SIZE, CHIP_SIZE * (11 / 48)), 0.045, 0.012);
  return squareChip;
}

/** AI models sit on a disc, as in the 2D icons: a matte puck with a rounded edge. */
export function roundChipGeometry(): ExtrudeGeometry {
  roundChip ??= slab(disc(CHIP_SIZE), 0.03, 0.015);
  return roundChip;
}

const faces = new Map<string, CanvasTexture>();

/**
 * A chip's face: the tile color with the bare mark drawn in the middle. Opaque on purpose — a transparent
 * mark gets dark fringes where it is filtered against empty pixels. `glyphSvg` is a glyph-variant string
 * from lib/glyphs.ts, requested at markPx() so its detail level matches. The mark is drawn once decoded.
 */
export function chipFace(key: string, glyphSvg: string, fill: string): CanvasTexture {
  const cached = faces.get(key);
  if (cached) return cached;
  const canvas = document.createElement("canvas");
  canvas.width = TEXTURE_PX;
  canvas.height = TEXTURE_PX;
  const ctx = canvas.getContext("2d");
  const texture = new CanvasTexture(canvas);
  texture.colorSpace = SRGBColorSpace;
  texture.anisotropy = 8;
  if (ctx) {
    ctx.fillStyle = fill;
    ctx.fillRect(0, 0, TEXTURE_PX, TEXTURE_PX);
    const image = new Image();
    image.src = svgDataUrl(glyphSvg);
    image
      .decode()
      .then(() => {
        const m = TEXTURE_PX * MARK_SCALE;
        ctx.drawImage(image, (TEXTURE_PX - m) / 2, (TEXTURE_PX - m) / 2, m, m);
        texture.needsUpdate = true;
      })
      .catch(() => {});
  }
  faces.set(key, texture);
  return texture;
}

/** Pixel size to request glyph SVGs at, so their optical detail level matches the texture. */
export const markPx = () => Math.round(TEXTURE_PX * MARK_SCALE);

let stageUsers = 0;

/** Holds the shared chip geometry and textures for a mounted scene; the returned function lets go. */
export function retainStageResources(): () => void {
  stageUsers += 1;
  return () => {
    stageUsers -= 1;
    setTimeout(() => {
      if (stageUsers > 0) return;
      squareChip?.dispose();
      roundChip?.dispose();
      squareChip = null;
      roundChip = null;
      faces.forEach((texture) => texture.dispose());
      faces.clear();
      halo?.dispose();
      halo = null;
    }, 0);
  };
}

let halo: CanvasTexture | null = null;

/** A soft radial falloff used as an alpha map (data, not color): the story's blue core's halo. */
export function haloMask(): CanvasTexture {
  if (halo) return halo;
  const size = 128;
  const canvas = document.createElement("canvas");
  canvas.width = size;
  canvas.height = size;
  const ctx = canvas.getContext("2d");
  if (ctx) {
    const g = ctx.createRadialGradient(size / 2, size / 2, 0, size / 2, size / 2, size / 2);
    g.addColorStop(0, "#ffffff");
    g.addColorStop(1, "#000000");
    ctx.fillStyle = g;
    ctx.fillRect(0, 0, size, size);
  }
  halo = new CanvasTexture(canvas);
  return halo;
}
