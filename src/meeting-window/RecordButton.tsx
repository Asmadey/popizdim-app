import React, { useEffect, useRef } from "react";
import {
  ATTACK,
  drawVoiceRing,
  RELEASE,
  SPIN_DEG_PER_S,
} from "@/overlay/VoiceOrb";

/** Units of the drawing; on the screen it is as large as the button. */
const SIZE = 48;
const CENTER = SIZE / 2;
/** Dimmed while nothing is being recorded. */
const RESTING = 0.45;
const WAKE = 0.1;
const SIGN_FADE = 0.2;
/** Without news for this long the level is taken for silence. */
const LEVEL_STALE_MS = 400;

interface RecordButtonProps {
  recording: boolean;
  disabled: boolean;
  label: string;
  onClick: () => void;
  /** Loudness of both tracks, 0 to 1, and when it came. */
  levelRef: React.MutableRefObject<{ value: number; at: number }>;
}

/** The dictation orb as a button: a square inside stops, a triangle goes on. */
export const RecordButton: React.FC<RecordButtonProps> = ({
  recording,
  disabled,
  label,
  onClick,
  levelRef,
}) => {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  // Kept between runs of the loop: it sleeps while there is nothing to move.
  const stateRef = useRef({
    env: 0,
    awake: recording ? 1 : RESTING,
    sign: recording ? 0 : 1,
    spin: 10,
  });

  useEffect(() => {
    const canvas = canvasRef.current;
    const ctx = canvas?.getContext("2d");
    if (!canvas || !ctx) return;
    const calm = window.matchMedia("(prefers-reduced-motion: reduce)");
    const state = stateRef.current;
    let frame = 0;
    let last = performance.now();

    const sign = (alpha: number, path: () => void) => {
      if (alpha < 0.02) return;
      ctx.save();
      ctx.translate(CENTER, CENTER);
      ctx.scale(0.6 + alpha * 0.4, 0.6 + alpha * 0.4);
      ctx.globalAlpha = alpha;
      ctx.beginPath();
      path();
      ctx.closePath();
      ctx.fill();
      ctx.stroke();
      ctx.restore();
    };

    const draw = (now: number) => {
      const { value, at } = levelRef.current;
      const level =
        recording && now - at < LEVEL_STALE_MS
          ? Math.min(1, Math.max(0, value))
          : 0;
      const awake = recording ? 1 : RESTING;
      const mark = recording ? 0 : 1;
      state.env += (level - state.env) * (level > state.env ? ATTACK : RELEASE);
      state.awake += (awake - state.awake) * (calm.matches ? 1 : WAKE);
      state.sign += (mark - state.sign) * (calm.matches ? 1 : SIGN_FADE);
      if (recording && !calm.matches)
        state.spin += (Math.min(100, now - last) / 1000) * SPIN_DEG_PER_S;
      last = now;

      const pixels = Math.round(
        canvas.clientWidth * (window.devicePixelRatio || 1),
      );
      if (canvas.width !== pixels) canvas.width = canvas.height = pixels;
      const scale = pixels / SIZE;
      ctx.setTransform(scale, 0, 0, scale, 0, 0);
      ctx.clearRect(0, 0, SIZE, SIZE);
      drawVoiceRing(ctx, {
        center: CENTER,
        angle: (state.spin * Math.PI) / 180,
        level: state.env,
        alpha: state.awake,
        scale,
      });
      ctx.shadowBlur = 0;
      ctx.lineJoin = "round";
      ctx.lineWidth = 2;
      ctx.fillStyle = "#ffffff";
      sign(1 - state.sign, () => ctx.rect(-3.5, -3.5, 7, 7));
      sign(state.sign, () => {
        ctx.moveTo(-3, -4.6);
        ctx.lineTo(5, 0);
        ctx.lineTo(-3, 4.6);
      });

      const settled =
        state.env < 0.005 &&
        Math.abs(awake - state.awake) < 0.005 &&
        Math.abs(mark - state.sign) < 0.005;
      if (recording || !settled) frame = requestAnimationFrame(draw);
    };
    frame = requestAnimationFrame(draw);
    return () => cancelAnimationFrame(frame);
  }, [recording, levelRef]);

  return (
    <button
      type="button"
      className="orb"
      aria-label={label}
      title={label}
      disabled={disabled}
      onClick={onClick}
    >
      <canvas ref={canvasRef} aria-hidden="true" />
    </button>
  );
};
