"use client";

/**
 * The vault: the Savant mark in 3D. Three platters — each rim a ring of cubies, a soft slate body with a
 * sticker on every outer face (the logo ball's six tones, components/brand/marks-logo.ts), capped by white
 * ceramic discs that hide the ring's back, as the logo does — and the core one gap above them.
 * In the finale the stickers' colors gather into the core, which becomes the logo's Rubik's ball
 * (components/brand/logo-ball.ts): a sphere in the logo's shadow tone wearing the 2D mark's own 54
 * stickers, turned so one cube corner faces the camera exactly as the 2D mark draws it.
 *
 * - Every step change turns the platters a quarter turn, like a cube's layers (the middle one turns back):
 *   one slow, eased move that settles well inside the stage's five seconds of motion. In "Start" the
 *   turns come home.
 * - "Intro": empty — spread apart, scrambled stickers, grey core.
 * - "Connect": the core turns blue a little with every account that lands, with a small pulse.
 * - "Control": the platters part and each ring solves into its vault color, sweeping round from
 *   12 o'clock; Personal, hidden from the AI, goes to the empty grey a beat later.
 * - "Start": back to the logo's spacing while the colors gather: the rings drain to plain slate, bottom
 *   one first, as the core grows to the logo's size, lets its blue go and fills with stickers from the
 *   corner facing you outward; its top layer then clicks a quarter turn, bringing the mist corner round
 *   into place (finale.ts). Then everything flattens
 *   into flat color — discs into the page, rims into the logo's plain ink arcs (the cubies give way to the
 *   logo's own band), the ball into its stickers' flat colors on the logo's shadow tone — and the shadow-grey ring draws
 *   from 12 o'clock both ways round: the vault is now a drawing of the logo, which the overlay swaps for
 *   the real SVG.
 *
 * Priority −5. Only the vault casts the contact shadow (everything else is on layer 1).
 */
import { ContactShadows } from "@react-three/drei";
import { useFrame } from "@react-three/fiber";
import { useEffect, useMemo, useRef, type RefObject } from "react";
import {
  BufferAttribute,
  BufferGeometry,
  Color,
  CustomBlending,
  CylinderGeometry,
  DoubleSide,
  ExtrudeGeometry,
  MeshStandardMaterial,
  Object3D,
  PlaneGeometry,
  RingGeometry,
  SphereGeometry,
  TorusGeometry,
  Vector3,
  type Group,
  type InstancedMesh,
  type Mesh,
  type MeshBasicMaterial,
  type MeshPhysicalMaterial,
} from "three";
import { RoundedBoxGeometry } from "three/examples/jsm/geometries/RoundedBoxGeometry.js";
import { BALL_DISPLAY, displayStickers3D, type BallSticker3D } from "@/components/brand/logo-ball";
import { LOGO_BALL_BODY, LOGO_RING, LOGO_RING_STICKERS, LOGO_STICKER_COLORS } from "@/components/brand/marks";
import { GATHER, aimBall, fillOrder, gatherPose, inTopLayer, stickerFill, type GatherPose } from "./finale";
import { COLOR, CUBE, RIM_INK, Smooth, Smooth2, approach, clamp01, easeInOutCubic, haloMask, roundedSquare, smoothstep } from "./kit";
import type { SceneLive } from "./live";
import { DISC, LOGO, STEP, VAULT, stepId } from "./poses";

const SMOOTH_TIME = 0.42;
const RING_SEGMENTS = 96;
/** Clearcoat at exactly 0 compiles a different shader; staying just above it avoids that hitch mid-finale. */
const CLEARCOAT_FLOOR = 1e-3;
/** "Control": Personal is hidden from the AI this long after the step starts — the step's punchline. */
const HIDE_PERSONAL_AT = 1.3;
/** "Start": the ring draws from 1.05 to 1.95 s. */
const RING_DRAW = [1.05, 1.95] as const;

/** Cubies round each rim, 10° apart. */
const CUBIES = LOGO_RING.count;
/**
 * One cubie in platter units (the rim's radius is 1), centered on the rim. A hair shorter than the logo's
 * stroke so the discs still cap it; its width leaves a groove at the outer face that closes toward the inner.
 */
const CUBIE = { width: 0.162, height: 0.17, depth: 0.12, radius: 0.02 };
/** A satin sticker on each outer face: a thin slab with soft bevelled edges. */
const STICKER_BEVEL = 0.003;
const STICKER_DEPTH = 0.003;
const STICKER_AT = 1 + CUBIE.depth / 2 + STICKER_DEPTH / 2 + STICKER_BEVEL - 0.001;
/**
 * Flattening, the stickers (ink by then) scale in toward the center until their fronts lie on the platter's
 * circle, inside the logo's band. They are built that much larger, so the rings keep the logo's proportions.
 */
const STICKER_HOME = 1 / (STICKER_AT + STICKER_DEPTH / 2 + STICKER_BEVEL);
const STICKER = {
  edge: LOGO_RING.edge / STICKER_HOME - 2 * STICKER_BEVEL,
  radius: LOGO_RING.corner / STICKER_HOME - STICKER_BEVEL,
  depth: STICKER_DEPTH,
  bevel: STICKER_BEVEL,
};
/** The quarter turns ease like the camera (two damped values in series): a gentle start, a soft landing. */
const TWIST_TIME = 0.45;
const TWIST_DIR = [1, -1, 1] as const;
/** Turns are counted from the finale's, so there every layer is home. */
const HOME_TWIST = VAULT.start.twist;
/** How long the solve takes to sweep round the ring (the first sticker starts, the last one follows). */
const SOLVE_TIME = 0.4;
const SOLVE_SWEEP = 0.5;
const BODY = { roughness: 0.5, clearcoat: 0.35, clearcoatRoughness: 0.35 };
const SATIN = { roughness: 0.38, clearcoat: 0.8, clearcoatRoughness: 0.2 };
/**
 * Stickers face sideways, away from most of the studio light, which turns pastels dusty. Each one glows
 * faintly in its own color instead, so the tones stay clean without lighting the whole scene brighter.
 */
const STICKER_GLOW = 0.3;
/** Solved rings take their vault color, softened a little toward white to sit with the calm stickers. */
const SOLVED_SOFTEN = 0.2;

/** Through the story the core keeps its own size; "Start" grows it to the logo's ball. */
const BALL_STORY = LOGO.coreRadius / LOGO.ballRadius;
/** In the 2D mark the ball's centre is this far above the ring's (world units: 12 grid to 1). */
const BALL_ABOVE_RING = (24 - BALL_DISPLAY.cy) / 12;
/** Stickers sit on a shell just above the body (whose facets dip a little under its radius). */
const STICKER_SHELL = 1.003;
/**
 * The turning top layer's stickers rise a hair further: the layer's edge on a cube-sphere is no circle of
 * latitude, so mid-turn they slide about a degree over their neighbours' and would z-fight.
 */
const LAYER_LIFT = 1.008 / STICKER_SHELL - 1;
/** Rings of the fan each sticker is built from, centre to edge: they keep it on the sphere, not a chord. */
const FAN_RINGS = 4;
/**
 * Until the flatten lands it, the grown ball keeps this much clear of the top disc (world units): the camera
 * is still on its way in, and from nearer in the mark's position would rest it on the white disc.
 */
const BALL_CLEAR = 0.1;
/** Leaving "Start", everything gathers back out at this rate. */
const UNGATHER_RATE = 10;

const white = new Color(COLOR.white);
const black = new Color(0x000000);
const page = new Color(COLOR.page);
const blue = new Color(COLOR.data);
const body = new Color(CUBE.body);
const shade = new Color(LOGO_BALL_BODY);
const ghostCore = new Color(COLOR.ghostCore);
const rimInk = RIM_INK.map((c) => new Color(c));
const target = new Color();
const paint = new Color();
const ray = new Vector3();
const markAt = new Vector3();
const ringAt = new Vector3();
const side = new Vector3();
const gather: GatherPose = { drain: [0, 0, 0], grow: 0, unblue: 0, filled: 0, quarter: 0 };
/** Whether a painted value is out of date: past a hair's change, or newly landed on 0 or 1 exactly. */
const stale = (was: number, now: number) => Math.abs(was - now) > 1e-4 || (was !== now && (now === 0 || now === 1));

/** Adds `glow × instance (or vertex) color` to a material's emission; the returned uniform sets the glow per frame. */
function glowInOwnColor(material: MeshStandardMaterial): { value: number } {
  const glow = (material.userData.glow as { value: number } | undefined) ?? { value: STICKER_GLOW };
  if (material.userData.glow) return glow;
  material.userData.glow = glow;
  material.onBeforeCompile = (shader) => {
    shader.uniforms.stickerGlow = glow;
    shader.fragmentShader = shader.fragmentShader
      .replace("#include <common>", "#include <common>\nuniform float stickerGlow;")
      .replace("#include <emissivemap_fragment>", "#include <emissivemap_fragment>\n\ttotalEmissiveRadiance += vColor.rgb * stickerGlow;");
  };
  return glow;
}

/**
 * Cuts the ball's stickers to the front cap the 2D mark draws. A fragment whose sphere normal is within the
 * rim's angle of the silhouette, as seen from the camera, is dropped and the body shows through: the
 * logo's rim, exact from any angle and at any size, with no ring to depth-sort against the sphere's front.
 * A sticker not yet filled in (vertex alpha 0) is dropped too: the meshes stay in the scene all story long,
 * so their shader is compiled before the finale needs it. While one fills (alpha below 1) it blends over the
 * body, its own glow included, so it fades in from the body's tone rather than appearing as a pale tile.
 */
function cutToFrontCap(material: MeshStandardMaterial, centre: { value: Vector3 }) {
  const glow = material.onBeforeCompile;
  material.onBeforeCompile = (shader, renderer) => {
    glow.call(material, shader, renderer);
    shader.uniforms.ballCentre = centre;
    shader.uniforms.ballRimH = { value: LOGO.ballRimH };
    shader.vertexShader = shader.vertexShader
      .replace("#include <common>", "#include <common>\nvarying vec3 vBallWorld;")
      .replace("#include <project_vertex>", "#include <project_vertex>\n\tvBallWorld = (modelMatrix * vec4(transformed, 1.0)).xyz;");
    shader.fragmentShader = shader.fragmentShader
      .replace("#include <common>", "#include <common>\nuniform vec3 ballCentre;\nuniform float ballRimH;\nvarying vec3 vBallWorld;")
      .replace(
        "#include <clipping_planes_fragment>",
        "#include <clipping_planes_fragment>\n\tif (vColor.a < 0.004 || dot(normalize(vBallWorld - ballCentre), normalize(cameraPosition - vBallWorld)) < ballRimH) discard;",
      );
  };
  // A stable key of its own (the default is the patch's source text).
  material.customProgramCacheKey = () => "ball-sticker";
}

/**
 * One ball sticker, ball-local: the exact boundary the 2D mark draws (every 2°), filled as a fan of rings
 * pushed back onto the sphere, so the face is curved like the body under it. Its color is per vertex, with
 * an alpha that fades it in over the body as it fills.
 */
function stickerGeometry(sticker: BallSticker3D): BufferGeometry {
  const outline = sticker.outline.filter((_, q) => q % 2 === 0);
  const m = outline.length;
  const c = new Vector3(...sticker.centre);
  const p = new Vector3();
  const positions = new Float32Array((1 + FAN_RINGS * m) * 3);
  const normals = new Float32Array(positions.length);
  const put = (v: number, point: Vector3) => {
    point.normalize().toArray(normals, v * 3);
    point.multiplyScalar(STICKER_SHELL * LOGO.ballRadius).toArray(positions, v * 3);
  };
  put(0, c.clone());
  for (let r = 1; r <= FAN_RINGS; r++) outline.forEach((o, q) => put(1 + (r - 1) * m + q, p.set(...o).lerp(c, 1 - r / FAN_RINGS)));
  // Wound to face outward, whichever way round the outline runs.
  const outward = p.set(...outline[0]!).sub(c).cross(new Vector3(...outline[1]!).sub(c)).dot(c) > 0;
  const index: number[] = [];
  const tri = (a: number, b: number, d: number) => (outward ? index.push(a, b, d) : index.push(a, d, b));
  for (let q = 0; q < m; q++) {
    const n = (q + 1) % m;
    tri(0, 1 + q, 1 + n);
    for (let r = 1; r < FAN_RINGS; r++) {
      const [a, b] = [1 + (r - 1) * m, 1 + r * m];
      tri(a + q, b + q, b + n);
      tri(a + q, b + n, a + n);
    }
  }
  const geometry = new BufferGeometry();
  geometry.setAttribute("position", new BufferAttribute(positions, 3));
  geometry.setAttribute("normal", new BufferAttribute(normals, 3));
  geometry.setAttribute("color", new BufferAttribute(new Float32Array((positions.length / 3) * 4), 4));
  geometry.setIndex(index);
  return geometry;
}

/** Lays a ring's instances round the rim, each facing out, at `radius` from the center. */
function placeRound(mesh: InstancedMesh | null, radius: number) {
  if (!mesh) return;
  const o = new Object3D();
  for (let k = 0; k < CUBIES; k++) {
    const a = (k / CUBIES) * Math.PI * 2;
    o.position.set(Math.sin(a) * radius, 0, Math.cos(a) * radius);
    o.rotation.set(0, a, 0);
    o.updateMatrix();
    mesh.setMatrixAt(k, o.matrix);
  }
  mesh.instanceMatrix.needsUpdate = true;
}

interface State {
  spacing: Smooth;
  solid: Color[];
  solve: Smooth[];
  twist: Smooth2[];
  /** What each ring's stickers were last painted with (repaint only on change). */
  painted: { solve: number; solid: Color; drain: number; flat: number }[];
  arrived: number;
  pulse: number;
  ring: number;
  /** "Start": how far the colors have gathered from the rings into the ball (0…1). */
  gather: number;
  /**
   * How far each ball sticker was last painted (repaint only on change), and for which build of them: a hot
   * reload rebuilds the stickers (useMemo) but keeps this ref, so their colors must be painted afresh.
   */
  ballPainted: { fill: number; flat: number }[];
  paintedFor: unknown;
  /** The stickers' shared material, of that same build. */
  stickerMat: MeshStandardMaterial | null;
}

export function Vault({ liveRef }: { liveRef: RefObject<SceneLive> }) {
  const geometry = useMemo(
    () => ({
      // The logo's rim — the stroke's own tube, its front half like the logo's arc — drawn flat under the
      // cubies as the scene flattens. A whole tube would peek out past the discs at the back of the ends.
      rim: new TorusGeometry(1, LOGO.rimTube, 16, 80, Math.PI),
      cubie: new RoundedBoxGeometry(CUBIE.width, CUBIE.height, CUBIE.depth, 3, CUBIE.radius),
      sticker: new ExtrudeGeometry(roundedSquare(STICKER.edge, STICKER.radius), {
        depth: STICKER.depth,
        bevelEnabled: true,
        bevelThickness: STICKER.bevel,
        bevelSize: STICKER.bevel,
        bevelSegments: 2,
        curveSegments: 6,
      }).center(),
      disc: new CylinderGeometry(DISC.radius, DISC.radius, 0.01, 128, 1),
      ball: new SphereGeometry(LOGO.ballRadius, 64, 48),
      halo: new PlaneGeometry(1.25, 1.25),
      cap: new SphereGeometry(LOGO.rimTube, 24, 12),
      ring: new RingGeometry(LOGO.ringRadius - LOGO.ringStroke / 2, LOGO.ringRadius + LOGO.ringStroke / 2, RING_SEGMENTS, 1, Math.PI / 2, Math.PI),
    }),
    [],
  );
  const scrambles = useMemo(() => LOGO_RING_STICKERS.map((ring) => ring.map((c) => new Color(LOGO_STICKER_COLORS[c]))), []);
  const mask = useMemo(() => haloMask(), []);
  // The ball's stickers: one mesh each, sharing one material (colors are per vertex), the top layer apart.
  const ball = useMemo(() => {
    const stickers = displayStickers3D();
    const fillAt = fillOrder(stickers);
    const centre = { value: new Vector3() };
    // A hair of depth offset too: from the stage's distance the shell is too close to the body for a 16-bit
    // depth buffer (some GPUs, software GL), which speckles the body through the stickers.
    const material = new MeshStandardMaterial({
      vertexColors: true,
      transparent: true,
      roughness: 0.45,
      metalness: 0,
      polygonOffset: true,
      polygonOffsetFactor: -1,
      polygonOffsetUnits: -4,
    });
    // Patched before its first compile.
    glowInOwnColor(material);
    cutToFrontCap(material, centre);
    return {
      stickers: stickers.map((s) => ({
        ...s,
        geometry: stickerGeometry(s),
        hex: new Color(LOGO_STICKER_COLORS[s.color]),
        fillAt: fillAt[s.cell]!,
        top: inTopLayer(s),
      })),
      material,
      centre,
    };
  }, []);
  useEffect(
    () => () => {
      for (const g of Object.values(geometry)) g.dispose();
      for (const s of ball.stickers) s.geometry.dispose();
      ball.material.dispose();
    },
    [geometry, ball],
  );

  const platters = useRef<(Group | null)[]>([]);
  const layers = useRef<(Group | null)[]>([]);
  const cubies = useRef<(InstancedMesh | null)[]>([]);
  const flatRims = useRef<(Mesh | null)[]>([]);
  const caps = useRef<(Mesh | null)[]>([]);
  const capMats = useRef<(MeshBasicMaterial | null)[]>([]);
  const stickers = useRef<(InstancedMesh | null)[]>([]);
  const bodies = useRef<(MeshPhysicalMaterial | null)[]>([]);
  const faces = useRef<(MeshPhysicalMaterial | null)[]>([]);
  const discs = useRef<(MeshPhysicalMaterial | null)[]>([]);
  const root = useRef<Group>(null);
  const ballAim = useRef<Group>(null);
  const ballTurn = useRef<Group>(null);
  const topLayer = useRef<Group>(null);
  const ballBody = useRef<MeshStandardMaterial>(null);
  const halo = useRef<Mesh>(null);
  const haloMat = useRef<MeshBasicMaterial>(null);
  const ring = useRef<Group>(null);
  const shadow = useRef<Group>(null);
  const state = useRef<State | null>(null);

  useFrame(({ camera }) => {
    const live = liveRef.current;
    const dt = liveRef.current.dt;
    const pose = VAULT[stepId(live.step)];
    const since = live.since;

    if (!state.current) {
      state.current = {
        spacing: new Smooth(pose.spacing),
        solid: pose.solved.map((c) => new Color(c ?? COLOR.ghostRim)),
        solve: pose.solved.map((c) => new Smooth(c ? 1 : 0)),
        twist: TWIST_DIR.map((d) => new Smooth2(d * (pose.twist - HOME_TWIST) * (Math.PI / 2))),
        painted: pose.solved.map(() => ({ solve: -1, solid: new Color(), drain: -1, flat: -1 })),
        arrived: live.arrived,
        pulse: 0,
        ring: 0,
        gather: live.step === STEP.start ? 1 : 0,
        ballPainted: [],
        paintedFor: null,
        stickerMat: null,
      };
    }
    const s = state.current;
    if (s.paintedFor !== ball) {
      s.ballPainted = ball.stickers.map(() => ({ fill: -1, flat: -1 }));
      s.paintedFor = ball;
      s.stickerMat = ball.material;
    }
    // Reduced motion jumps to every pose, but only once a dip has faded out: while it fades, hold still.
    const snap = live.snap || (live.reduced && !live.hold);

    // Spacing waits a beat in two places: the finale (for the threads to undraw) and "Connect" (for the
    // first accounts to be on their way in).
    const filling = live.step === STEP.connect && live.prev === STEP.intro;
    const spacingWait = live.step === STEP.start ? 0.1 : filling ? 0.3 : 0;
    if (live.snap) s.spacing.snap(pose.spacing);
    else if (!live.hold && since >= spacingWait) s.spacing.to(pose.spacing, SMOOTH_TIME, dt);
    const spacing = s.spacing.value;
    live.spacing = spacing;

    // A small pulse each time another account lands (none with reduced motion).
    if (live.arrived > s.arrived + 0.001 && !live.snap && !live.reduced) s.pulse = 1;
    s.arrived = live.arrived;
    s.pulse = approach(s.pulse, 0, 7, dt);

    // "Start": the colors gather from the rings into the ball (at once with reduced motion); leaving, they
    // quickly go back.
    const gathered = live.step === STEP.start ? (live.reduced ? 1 : clamp01((since - GATHER[0]) / (GATHER[1] - GATHER[0]))) : 0;
    if (snap) s.gather = gathered;
    else if (!live.hold) s.gather = gathered >= s.gather ? gathered : approach(s.gather, gathered, UNGATHER_RATE, dt);
    if (s.gather < 1e-4 && gathered === 0) s.gather = 0;
    const { drain: drains, grow, unblue, filled, quarter } = gatherPose(s.gather, gather);

    const f = live.flatten;
    // Where each rim turns away from the camera, left and right: the logo's arcs end there in round caps.
    if (root.current) root.current.worldToLocal(side.copy(camera.position));
    const facing = Math.atan2(side.x, side.z);
    side.set(side.z, 0, -side.x).normalize();
    for (let i = 0; i < 3; i++) {
      const group = platters.current[i];
      if (group) group.position.y = (1 - i) * spacing;

      // The layer's quarter turns.
      const twist = s.twist[i]!;
      const turned = TWIST_DIR[i]! * (pose.twist - HOME_TWIST) * (Math.PI / 2);
      if (snap) twist.snap(turned);
      else if (!live.hold) twist.to(turned, TWIST_TIME, dt);
      const layer = layers.current[i];
      if (layer) layer.rotation.y = twist.value;
      // Fully flat, the cubies and stickers leave the logo's own band: no grooves, exactly its plain arc.
      const cubieMesh = cubies.current[i];
      if (cubieMesh) cubieMesh.visible = f < 0.999;
      const mesh = stickers.current[i];
      if (mesh) {
        mesh.visible = f < 0.999;
        mesh.scale.setScalar(1 + (STICKER_HOME - 1) * f);
      }
      // The flat band fades in over the second half of the flatten, once the cubies are dark: drawn over the
      // discs, at once it would put a hard ink edge on the still-white platters.
      const band = smoothstep(0.5, 1, f);
      const flatRim = flatRims.current[i];
      if (flatRim) {
        flatRim.visible = band > 0.001;
        // Laid flat, its half turned to face the camera.
        flatRim.rotation.set(Math.PI / 2, facing, 0, "YXZ");
        (flatRim.material as MeshBasicMaterial).opacity = band;
      }
      for (let k = 0; k < 2; k++) {
        const cap = caps.current[i * 2 + k];
        if (!cap) continue;
        cap.visible = f > 0.75;
        cap.position.copy(side).multiplyScalar(k ? -1 : 1);
        // Over the cubies' ends until they go, so last of all.
        const capMat = capMats.current[i * 2 + k];
        if (capMat) capMat.opacity = smoothstep(0.75, 1, f);
      }

      // Solved or scrambled — with Personal greying out late in "Control".
      let solvedTo = pose.solved[i];
      if (live.step === STEP.control && i === 2) solvedTo = live.reduced || since >= HIDE_PERSONAL_AT ? COLOR.ghostRim : COLOR.personal;
      const solve = s.solve[i]!;
      const solid = s.solid[i]!;
      if (solvedTo) {
        target.set(solvedTo).lerp(white, SOLVED_SOFTEN);
        if (snap || solve.value < 0.001) solid.copy(target);
        else if (!live.hold) solid.lerp(target, 1 - Math.exp(-6 * dt));
      }
      if (snap) solve.snap(solvedTo ? 1 : 0);
      else if (!live.hold) solve.to(solvedTo ? 1 : 0, SOLVE_TIME, dt);

      // Stickers: scrambled or solved; in the finale drained to the body's slate, then flat into the rim's ink.
      const drain = drains[i]!;
      const painted = s.painted[i]!;
      if (mesh && (stale(painted.solve, solve.value) || !painted.solid.equals(solid) || stale(painted.drain, drain) || stale(painted.flat, f))) {
        const colors = scrambles[i]!;
        for (let k = 0; k < CUBIES; k++) {
          const from = (k / CUBIES) * SOLVE_SWEEP;
          paint.copy(colors[k]!).lerp(solid, smoothstep(from, from + 1 - SOLVE_SWEEP, solve.value));
          mesh.setColorAt(k, paint.lerp(body, drain).lerp(rimInk[i]!, f));
        }
        if (mesh.instanceColor) mesh.instanceColor.needsUpdate = true;
        painted.solve = solve.value;
        painted.solid.copy(solid);
        painted.drain = drain;
        painted.flat = f;
      }

      // Flatten: the body into the logo's ink shade, the stickers into their own flat colors.
      for (const [mat, base, finish] of [
        [bodies.current[i], body, BODY],
        [faces.current[i], white, SATIN],
      ] as const) {
        if (!mat) continue;
        mat.color.copy(base).lerp(black, f);
        mat.emissive.set(mat === bodies.current[i] ? RIM_INK[i]! : COLOR.white);
        mat.emissiveIntensity = mat === bodies.current[i] ? f : 0;
        mat.clearcoat = Math.max(CLEARCOAT_FLOOR, finish.clearcoat * (1 - f));
        mat.envMapIntensity = 1 - f;
      }
      if (faces.current[i]) glowInOwnColor(faces.current[i]!).value = STICKER_GLOW + (1 - STICKER_GLOW) * f;
      for (const disc of [discs.current[i * 2], discs.current[i * 2 + 1]]) {
        if (!disc) continue;
        disc.color.copy(white).lerp(black, f);
        disc.emissive.copy(page);
        disc.emissiveIntensity = f;
        disc.clearcoat = Math.max(CLEARCOAT_FLOOR, 1 - f);
        disc.envMapIntensity = 1 - f;
      }
    }

    // The core, one gap above the top platter, always turned so that once it wears its stickers one cube
    // corner faces the camera from the 2D mark's own angle (finale.ts aimBall).
    const aim = ballAim.current;
    const turn = ballTurn.current;
    if (aim && turn && root.current) {
      // "Start" grows it to the logo's size before the flatten; the landing pulse is for the story size only.
      turn.scale.setScalar((BALL_STORY + (1 - BALL_STORY) * grow) * (1 + 0.06 * s.pulse * (1 - grow)));

      // The 2D mark puts the ball 11 grid above the ring's centre, but in perspective it sits nearer the camera
      // than the ring and lands a hair high, so grown it slides down the vault's axis to where the camera's ray
      // through the mark's centre (on the ring's camera-facing plane) meets it.
      const eye = root.current.worldToLocal(ray.copy(camera.position));
      let y = spacing * 2;
      if (grow > 0) {
        markAt.setFromMatrixColumn(camera.matrixWorld, 1).multiplyScalar(BALL_ABOVE_RING);
        markAt.add(root.current.localToWorld(ringAt.set(0, LOGO.ringY, 0)));
        root.current.worldToLocal(markAt).sub(eye);
        const t = -(eye.x * markAt.x + eye.z * markAt.z) / (markAt.x * markAt.x + markAt.z * markAt.z);
        y += grow * (eye.y + t * markAt.y - y);
        // Growing, it keeps clear of the top disc; it settles onto the mark's spot as the scene flattens.
        const clear = spacing + DISC.lift + BALL_CLEAR + turn.scale.y * LOGO.ballRadius;
        y += grow * (1 - f) * Math.max(0, clear - y);
      }
      aim.position.y = y;
      halo.current?.position.copy(aim.position);

      aimBall(aim, turn, ray.sub(aim.position));
      aim.getWorldPosition(ball.centre.value);
    }

    // The top layer clicks a quarter turn into place once the stickers facing you have filled in (no turn
    // with reduced motion, which jumps straight to the end), lifted clear of its neighbours while it moves.
    if (topLayer.current) {
      topLayer.current.rotation.y = -quarter;
      topLayer.current.scale.setScalar(1 + LAYER_LIFT * smoothstep(0, 0.15, quarter));
    }

    // Stickers fade in over the body from the corner facing you; flat in the finale, where the slivers the
    // 2D mark leaves out at the limb go into the body's tone.
    for (let k = 0; k < ball.stickers.length; k++) {
      const sticker = ball.stickers[k]!;
      const painted = s.ballPainted[k]!;
      const fill = stickerFill(sticker.fillAt, filled);
      const flat = sticker.hidden ? f : 0;
      if (!stale(painted.fill, fill) && !stale(painted.flat, flat)) continue;
      paint.copy(sticker.hex).lerp(shade, flat);
      const colors = sticker.geometry.getAttribute("color") as BufferAttribute;
      for (let v = 0; v < colors.count; v++) colors.setXYZW(v, paint.r, paint.g, paint.b, fill);
      colors.needsUpdate = true;
      painted.fill = fill;
      painted.flat = flat;
    }
    const faceMat = s.stickerMat;
    if (faceMat) {
      faceMat.color.copy(white).lerp(black, f);
      faceMat.envMapIntensity = 1 - f;
      glowInOwnColor(faceMat).value = STICKER_GLOW + (1 - STICKER_GLOW) * f;
    }

    // The body: grey while empty, blue as accounts land; in the finale the blue gives way to the logo's
    // shadow tone, flat at the end. The halo goes with the blue.
    const lit = live.arrived;
    const ballMat = ballBody.current;
    if (ballMat) {
      ballMat.color.copy(ghostCore).lerp(blue, lit).lerp(shade, unblue).lerp(black, f);
      ballMat.emissive.copy(blue).multiplyScalar(0.85 * lit * (1 - unblue) * (1 - f)).add(target.copy(shade).multiplyScalar(f));
      ballMat.envMapIntensity = 1 - f;
    }
    if (halo.current) halo.current.quaternion.copy(camera.quaternion);
    if (haloMat.current) haloMat.current.opacity = 0.22 * smoothstep(0.75, 1, lit) * (1 - unblue);

    // The finale's ring: draws on after the flatten, undraws fast on the way back.
    const drawn = live.step === STEP.start && !live.hold ? (live.reduced ? 1 : easeInOutCubic(smoothstep(RING_DRAW[0], RING_DRAW[1], since))) : 0;
    s.ring = drawn >= s.ring || live.snap ? drawn : approach(s.ring, drawn, 12, dt);
    if (ring.current) {
      ring.current.quaternion.copy(camera.quaternion);
      ring.current.visible = s.ring > 0.003;
    }
    geometry.ring.setDrawRange(0, (s.ring > 0.995 ? RING_SEGMENTS : Math.round(RING_SEGMENTS * s.ring)) * 6);

    // The contact shadow sits just under the bottom platter and fades out as the scene flattens.
    const sh = shadow.current;
    if (sh) {
      sh.position.y = -spacing - 0.1;
      const plane = sh.children[0] as Mesh<PlaneGeometry, MeshBasicMaterial> | undefined;
      if (plane) plane.material.opacity = 0.3 * (1 - f);
    }
  }, -5);
  return (
    <group ref={root}>
      {[0, 1, 2].map((i) => (
        <group
          key={i}
          ref={(el) => {
            platters.current[i] = el;
          }}
        >
          <group
            ref={(el) => {
              layers.current[i] = el;
            }}
          >
            <instancedMesh
              args={[geometry.cubie, undefined, CUBIES]}
              ref={(el) => {
                cubies.current[i] = el;
                placeRound(el, 1);
              }}
            >
              <meshPhysicalMaterial
                ref={(el) => {
                  bodies.current[i] = el;
                }}
                color={CUBE.body}
                metalness={0}
                {...BODY}
              />
            </instancedMesh>
            <instancedMesh
              args={[geometry.sticker, undefined, CUBIES]}
              ref={(el) => {
                stickers.current[i] = el;
                placeRound(el, STICKER_AT);
                // Colors before the first frame, so the shader compiles with instance colors from the start.
                el?.setColorAt(0, scrambles[i]![0]!);
              }}
            >
              <meshPhysicalMaterial
                ref={(el) => {
                  faces.current[i] = el;
                  // Patched before its first compile.
                  if (el) glowInOwnColor(el);
                }}
                color={COLOR.white}
                metalness={0}
                {...SATIN}
              />
            </instancedMesh>
          </group>
          {/*
            The logo's band, flat: its front half only, drawn over the discs (whose lift would otherwise
            nibble its inner edge) but before everything else, without writing depth, so the cubies, stickers
            and ball still draw over it. It fades in late in the flatten, like its caps.
          */}
          <mesh
            ref={(el) => {
              flatRims.current[i] = el;
            }}
            geometry={geometry.rim}
            renderOrder={-1}
            visible={false}
          >
            {/* Blended for its fade-in, yet kept in the opaque pass (not `transparent`) so it still draws first. */}
            <meshBasicMaterial color={RIM_INK[i]} blending={CustomBlending} opacity={0} depthTest={false} depthWrite={false} />
          </mesh>
          {/*
            The logo's round line caps, flat: the discs hide the top of the rim's ends, which the logo's arcs
            still draw. Over everything, fading in at the very end of the flatten.
          */}
          {[0, 1].map((k) => (
            <mesh
              key={k}
              ref={(el) => {
                caps.current[i * 2 + k] = el;
              }}
              geometry={geometry.cap}
              layers={1}
              renderOrder={1}
              visible={false}
            >
              <meshBasicMaterial
                ref={(el) => {
                  capMats.current[i * 2 + k] = el;
                }}
                color={RIM_INK[i]}
                transparent
                opacity={0}
                depthTest={false}
                depthWrite={false}
              />
            </mesh>
          ))}
          {[DISC.lift, -DISC.lift].map((y, k) => (
            <mesh key={y} geometry={geometry.disc} position-y={y} renderOrder={-2}>
              <meshPhysicalMaterial
                ref={(el) => {
                  discs.current[i * 2 + k] = el;
                }}
                color={COLOR.white}
                roughness={0.35}
                metalness={0}
                clearcoat={1}
                clearcoatRoughness={0.1}
              />
            </mesh>
          ))}
        </group>
      ))}

      <group ref={ballAim}>
        <group ref={ballTurn}>
          <mesh geometry={geometry.ball}>
            <meshStandardMaterial ref={ballBody} color={COLOR.ghostCore} emissiveIntensity={1} roughness={0.5} metalness={0} />
          </mesh>
          <group ref={topLayer}>
            {ball.stickers
              .filter((s) => s.top)
              .map((s) => (
                <mesh key={s.cell} geometry={s.geometry} material={ball.material} />
              ))}
          </group>
          {ball.stickers
            .filter((s) => !s.top)
            .map((s) => (
              <mesh key={s.cell} geometry={s.geometry} material={ball.material} />
            ))}
        </group>
      </group>

      <mesh ref={halo} geometry={geometry.halo} layers={1} renderOrder={2}>
        <meshBasicMaterial ref={haloMat} color={COLOR.data} alphaMap={mask} transparent opacity={0} depthWrite={false} />
      </mesh>

      <group ref={ring} position-y={LOGO.ringY}>
        <mesh geometry={geometry.ring} layers={1} renderOrder={3}>
          <meshBasicMaterial color={LOGO_BALL_BODY} side={DoubleSide} />
        </mesh>
        <mesh geometry={geometry.ring} layers={1} renderOrder={3} scale-x={-1}>
          <meshBasicMaterial color={LOGO_BALL_BODY} side={DoubleSide} />
        </mesh>
      </group>

      <ContactShadows ref={shadow} scale={4.5} resolution={512} blur={2.4} far={1} opacity={0.3} color={COLOR.ink} />
    </group>
  );
}
