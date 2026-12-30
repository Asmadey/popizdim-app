import React, { useEffect, useRef } from "react";

// Geometry and timing measured frame by frame from the reference recording
// (60 fps, 2x). Sizes are CSS px; L is the voice envelope in 0..1.
const SIZE = 40;
const DOT_R = 3.15;
const RING_R = [14, 14.75]; // quiet → loud: the ring grows slightly outward
const RING_W = [2.1, 4.1]; // and thickens
const RING_ALPHA = [0.56, 1];
const DUTY = [0.47, 0.93]; // share of the circle covered by dashes
const DASHES = 12;
export const SPIN_DEG_PER_S = 21;
const GLOW = 4.5;
// Per-frame envelope: ~80 ms to light up, ~270 ms to fade (at 60 fps).
export const ATTACK = 0.35;
export const RELEASE = 0.12;
// The visualizer's buckets sit around 0.2–0.5 for normal speech.
const GAIN = 1.8;
const VOICE_BUCKETS = 10;

// Processing spinner: a bright arc over a faint track on the same radius.
const SPIN_R = 13;
const SPIN_W = 2.6;
const SPIN_ARC = 0.3; // share of the circle
const SPIN_PERIOD_S = 0.9;
const SPIN_TRACK_ALPHA = 0.18;
// Crossfade between the voice ring and the spinner, per frame (~200 ms).
const MODE_FADE = 0.15;

const lerp = (a: number[], t: number) => a[0] + (a[1] - a[0]) * t;

interface VoiceRing {
  center: number;
  /** Radians. */
  angle: number;
  level: number;
  alpha: number;
  /** Device pixels per unit; shadows ignore the canvas transform. */
  scale: number;
}

/** The dashed ring; the record button of the meeting window draws it too. */
export const drawVoiceRing = (
  ctx: CanvasRenderingContext2D,
  { center, angle, level: L, alpha, scale }: VoiceRing,
): void => {
  const r = lerp(RING_R, L);
  const w = lerp(RING_W, L);
  const duty = lerp(DUTY, L);
  const glow = Math.max(0, (L - 0.15) / 0.85);
  ctx.lineCap = "round";
  ctx.strokeStyle = "#ffffff";
  ctx.lineWidth = w;
  ctx.globalAlpha = lerp(RING_ALPHA, L) * alpha;
  ctx.shadowColor = `rgba(255,255,255,${(glow * 0.55).toFixed(3)})`;
  ctx.shadowBlur = glow > 0 ? GLOW * scale : 0;
  const seg = (2 * Math.PI) / DASHES;
  // Round caps add w/2 at each end; trim so the visible duty matches.
  const len = Math.max(0.01, seg * duty - (L > 0.9 ? 0 : (w / r) * 0.6));
  for (let i = 0; i < DASHES; i++) {
    const s = angle + i * seg + (w / r) * 0.3;
    ctx.beginPath();
    ctx.arc(center, center, r, s, s + len);
    ctx.stroke();
  }
};

interface VoiceOrbProps {
  /** Latest raw `mic-level` buckets (0..1), written by the overlay. */
  levelsRef: React.MutableRefObject<number[]>;
  /** False until the first microphone samples arrive. */
  ready: boolean;
  /** Recording has stopped and the audio is being transcribed/processed. */
  working?: boolean;
  /** Spoken status while working (the orb itself has no visible text). */
  label?: string;
}

/**
 * Black round overlay indicator: a dashed ring that pulses with the voice while
 * recording, crossfading into a spinner while the recording is processed.
 */
const VoiceOrb: React.FC<VoiceOrbProps> = ({
  levelsRef,
  ready,
  working = false,
  label,
}) => {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const readyRef = useRef(ready);
  readyRef.current = ready;
  const workingRef = useRef(working);
  workingRef.current = working;

  useEffect(() => {
    const canvas = canvasRef.current;
    const ctx = canvas?.getContext("2d");
    if (!canvas || !ctx) return;

    const reduceMotion = window.matchMedia(
      "(prefers-reduced-motion: reduce)",
    ).matches;
    let env = 0;
    // 0 = voice ring, 1 = spinner. Starts settled so a working-first mount
    // doesn't flash the ring.
    let mode = workingRef.current ? 1 : 0;
    let raf = 0;
    const start = performance.now();

    const draw = (now: number) => {
      const dpr = window.devicePixelRatio || 1;
      if (canvas.width !== SIZE * dpr) {
        canvas.width = SIZE * dpr;
        canvas.height = SIZE * dpr;
      }

      const levels = levelsRef.current;
      let sum = 0;
      for (let i = 0; i < VOICE_BUCKETS; i++) sum += levels[i] || 0;
      const target =
        readyRef.current && !workingRef.current
          ? Math.min(1, (sum / VOICE_BUCKETS) * GAIN)
          : 0;
      env += (target - env) * (target > env ? ATTACK : RELEASE);
      const L = env;
      mode += ((workingRef.current ? 1 : 0) - mode) * MODE_FADE;

      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, SIZE, SIZE);
      const c = SIZE / 2;

      if (mode > 0.01) {
        const t = (now - start) / 1000;
        const head = reduceMotion ? 0 : (t / SPIN_PERIOD_S) * 2 * Math.PI;
        ctx.shadowBlur = 0;
        ctx.lineCap = "round";
        ctx.strokeStyle = "#ffffff";
        ctx.lineWidth = SPIN_W;
        ctx.globalAlpha = SPIN_TRACK_ALPHA * mode;
        ctx.beginPath();
        ctx.arc(c, c, SPIN_R, 0, 2 * Math.PI);
        ctx.stroke();
        ctx.globalAlpha = mode;
        ctx.beginPath();
        ctx.arc(c, c, SPIN_R, head, head + SPIN_ARC * 2 * Math.PI);
        ctx.stroke();
      }
      if (mode > 0.99) {
        raf = requestAnimationFrame(draw);
        return;
      }
      const voice = 1 - mode;
      const spin = reduceMotion ? 0 : ((now - start) / 1000) * SPIN_DEG_PER_S;
      const angle = ((10 + spin) * Math.PI) / 180;

      // Before capture starts the whole mark rests dimmed.
      const base = (readyRef.current || workingRef.current ? 1 : 0.45) * voice;

      drawVoiceRing(ctx, {
        center: c,
        angle,
        level: L,
        alpha: base,
        scale: dpr,
      });

      ctx.shadowBlur = 0;
      ctx.globalAlpha = base;
      ctx.fillStyle = "#ffffff";
      ctx.beginPath();
      ctx.arc(c, c, DOT_R, 0, 2 * Math.PI);
      ctx.fill();

      raf = requestAnimationFrame(draw);
    };

    raf = requestAnimationFrame(draw);
    return () => cancelAnimationFrame(raf);
  }, [levelsRef]);

  return (
    <div
      className="sorb"
      role={working ? "status" : undefined}
      aria-label={working ? label : undefined}
      aria-hidden={working ? undefined : true}
    >
      <canvas
        ref={canvasRef}
        aria-hidden="true"
        style={{ width: SIZE, height: SIZE }}
      />
    </div>
  );
};

export default VoiceOrb;
