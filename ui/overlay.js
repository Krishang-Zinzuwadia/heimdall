// Heimdall overlay HUD: reticle, dwell ring, click pulse, calibration dot,
// and state chips. Consumes `heimdall://event` payloads from the desktop shell.

const DESIGN_W = 1920;
const DESIGN_H = 1080;
const DWELL_RADIUS = 36;
const DWELL_CIRCUMFERENCE = 2 * Math.PI * DWELL_RADIUS;

const $ = (id) => document.getElementById(id);
const listen = window.__TAURI__.event.listen;

let chipTimer = null;
let dwellActive = false;

// --- Fluid gaze trail ------------------------------------------------------
// Keeps the recent gaze points for ~700 ms and renders them as a fading
// tapered line behind the reticle, so tracking smoothness and jitter are
// visible at a glance. Points older than the window fade out.

const TRAIL_WINDOW_MS = 700;
const TRAIL_MAX_POINTS = 90;
const TRAIL_FADE_MS = 350;
let trailPoints = [];
let trailVisible = false;

function trailCanvas() {
  return $("trail");
}

function resizeTrailCanvas() {
  const canvas = trailCanvas();
  const dpr = window.devicePixelRatio || 1;
  canvas.width = Math.floor(window.innerWidth * dpr);
  canvas.height = Math.floor(window.innerHeight * dpr);
  const ctx = canvas.getContext("2d");
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
}

function pushTrailPoint(sx, sy) {
  const now = performance.now();
  trailPoints.push({ x: sx, y: sy, t: now });
  if (trailPoints.length > TRAIL_MAX_POINTS) {
    trailPoints.shift();
  }
  if (!trailVisible) {
    trailVisible = true;
    trailCanvas().classList.remove("hidden");
  }
}

function clearTrail() {
  trailPoints = [];
  trailVisible = false;
  const canvas = trailCanvas();
  const ctx = canvas.getContext("2d");
  ctx.clearRect(0, 0, window.innerWidth, window.innerHeight);
  canvas.classList.add("hidden");
}

function drawTrail() {
  stepReticle();
  if (trailVisible) {
    const now = performance.now();
    trailPoints = trailPoints.filter((p) => now - p.t <= TRAIL_WINDOW_MS + TRAIL_FADE_MS);
    const canvas = trailCanvas();
    const ctx = canvas.getContext("2d");
    ctx.clearRect(0, 0, window.innerWidth, window.innerHeight);
    if (trailPoints.length >= 2) {
      ctx.lineCap = "round";
      ctx.lineJoin = "round";
      for (let i = 1; i < trailPoints.length; i++) {
        const a = trailPoints[i - 1];
        const b = trailPoints[i];
        const age = now - b.t;
        const fade = Math.max(0, 1 - age / (TRAIL_WINDOW_MS + TRAIL_FADE_MS));
        const w = 1.5 + 3.5 * (i / trailPoints.length);
        ctx.strokeStyle = `rgba(96, 180, 255, ${(0.55 * fade).toFixed(3)})`;
        ctx.lineWidth = w;
        ctx.beginPath();
        ctx.moveTo(a.x, a.y);
        ctx.lineTo(b.x, b.y);
        ctx.stroke();
      }
    }
    if (trailPoints.length === 0) {
      trailVisible = false;
      canvas.classList.add("hidden");
    }
  }
  requestAnimationFrame(drawTrail);
}

window.addEventListener("resize", resizeTrailCanvas);
resizeTrailCanvas();
requestAnimationFrame(drawTrail);

// --- Fluid reticle ---------------------------------------------------------
// The reticle glides toward each gaze target (lerp per animation frame) so it
// feels fluid instead of teleporting between camera frames. The trail keeps
// the raw points for honest accuracy diagnostics.

const RETICLE_EASE = 0.35;
let reticleTarget = null; // latest gaze point (screen px)
let reticlePos = null; // smoothed current point
let reticleVisible = false;

function placeReticle(sx, sy) {
  reticleTarget = { x: sx, y: sy };
  if (!reticleVisible) {
    reticleVisible = true;
    reticlePos = { x: sx, y: sy };
    $("reticle").classList.remove("hidden");
  }
}

function hideReticle() {
  reticleVisible = false;
  reticleTarget = null;
  reticlePos = null;
  $("reticle").classList.add("hidden");
}

function stepReticle() {
  if (reticleVisible && reticleTarget && reticlePos) {
    reticlePos.x += (reticleTarget.x - reticlePos.x) * RETICLE_EASE;
    reticlePos.y += (reticleTarget.y - reticlePos.y) * RETICLE_EASE;
    place($("reticle"), reticlePos.x, reticlePos.y);
    if (dwellActive) {
      place($("dwell"), reticlePos.x, reticlePos.y);
    }
  }
}

function toScreen(x, y) {
  return {
    sx: (x / DESIGN_W) * window.innerWidth,
    sy: (y / DESIGN_H) * window.innerHeight,
  };
}

function place(el, sx, sy) {
  el.style.left = `${sx}px`;
  el.style.top = `${sy}px`;
}

function clamp01(value) {
  return Math.max(0, Math.min(1, value));
}

function showChip(text, ms = 1600) {
  const chip = $("chip");
  chip.textContent = text;
  chip.classList.remove("hidden");
  clearTimeout(chipTimer);
  chipTimer = setTimeout(() => chip.classList.add("hidden"), ms);
}

function hideAll() {
  ["dwell", "click-pulse", "cal-target", "frame"].forEach((id) =>
    $(id).classList.add("hidden")
  );
  $("frame").classList.remove("paused", "calibrating");
  dwellActive = false;
  hideReticle();
  clearTrail();
  const arc = $("dwell-arc");
  arc.style.strokeDasharray = `${DWELL_CIRCUMFERENCE}`;
  arc.style.strokeDashoffset = `${DWELL_CIRCUMFERENCE}`;
}

function initDwellArc() {
  const arc = $("dwell-arc");
  arc.style.strokeDasharray = `${DWELL_CIRCUMFERENCE}`;
  arc.style.strokeDashoffset = `${DWELL_CIRCUMFERENCE}`;
}

function handleEvent(variant, d) {
  switch (variant) {
    case "StateChanged": {
      hideAll();
      const frame = $("frame");
      const st = String(d.state ?? "").toLowerCase();
      if (st === "tracking") {
        frame.classList.remove("hidden");
        showChip("Eyes active", 1300);
      } else if (st === "paused") {
        frame.classList.remove("hidden");
        frame.classList.add("paused");
        showChip("Looking for your face…", 4000);
      } else if (st === "calibrating") {
        frame.classList.remove("hidden");
        frame.classList.add("calibrating");
        showChip("Calibration — follow the dot", 2600);
      } else if (st === "fault") {
        showChip("Tracking fault — session stopped", 2600);
      }
      break;
    }
    case "PointerMoved": {
      const target = d.target;
      const pt = toScreen(target.x, target.y);
      placeReticle(pt.sx, pt.sy);
      $("reticle").classList.toggle("fixated", !!target.fixation);
      pushTrailPoint(pt.sx, pt.sy);
      break;
    }
    case "Intent": {
      handleIntent(d);
      break;
    }
    case "Click": {
      const pt = toScreen(d.x, d.y);
      const pulse = $("click-pulse");
      place(pulse, pt.sx, pt.sy);
      pulse.classList.remove("hidden", "pulse");
      void pulse.offsetWidth;
      pulse.classList.add("pulse");
      setTimeout(() => pulse.classList.add("hidden"), 420);
      $("dwell").classList.add("hidden");
      dwellActive = false;
      break;
    }
    case "Calibration": {
      handleCalibration(d);
      break;
    }
    case "FaceLost": {
      showChip("Face lost — pausing", 2200);
      break;
    }
    case "FaceReacquired": {
      showChip("Face found — resuming", 1400);
      break;
    }
    case "QualityHint": {
      showChip(d.hint, 2200);
      break;
    }
    case "MouseOverride": {
      showChip("Mouse override — gaze paused", 1600);
      break;
    }
    case "Error": {
      showChip(`Error: ${d.message}`, 3200);
      break;
    }
    default:
      break;
  }
}

function handleIntent(d) {
  switch (d.type) {
    case "dwell_started": {
      const pt = toScreen(d.anchor.x, d.anchor.y);
      const svg = $("dwell");
      place(svg, pt.sx, pt.sy);
      svg.classList.remove("hidden");
      dwellActive = true;
      const arc = $("dwell-arc");
      arc.style.strokeDashoffset = `${DWELL_CIRCUMFERENCE}`;
      break;
    }
    case "dwell_progress": {
      const pt = toScreen(d.anchor.x, d.anchor.y);
      const svg = $("dwell");
      if (!dwellActive) {
        place(svg, pt.sx, pt.sy);
        svg.classList.remove("hidden");
        dwellActive = true;
      }
      const arc = $("dwell-arc");
      arc.style.strokeDashoffset = `${DWELL_CIRCUMFERENCE * (1 - clamp01(d.progress))}`;
      break;
    }
    case "dwell_canceled": {
      $("dwell").classList.add("hidden");
      dwellActive = false;
      break;
    }
    case "pointer_freeze": {
      $("reticle").classList.toggle("frozen", !!d.frozen);
      break;
    }
    case "blink_ignored": {
      if (d.reason === "prolonged") {
        showChip("Eyes resting — no click", 1500);
      } else if (d.reason === "right_click_disabled") {
        showChip("Wink ignored (right-click off)", 1500);
      } else if (d.reason === "spatial_guard_failed") {
        showChip("Blink ignored — gaze not settled", 1500);
      }
      break;
    }
    case "blink_feedback": {
      const kind = String(d.kind ?? "");
      const held = Math.round(d.duration_ms ?? 0);
      const need = Math.round(d.intent_min_ms ?? 0);
      if (kind === "asymmetric_noisy") {
        showChip(`Blink uneven — one eye weak (${held} ms)`, 1900);
      } else if (kind === "involuntary" || kind === "involuntary_doublet") {
        showChip(`Blink ${held} ms — hold ≥ ${need} ms to click`, 1900);
      }
      break;
    }
    default:
      break;
  }
}

function handleCalibration(d) {
  const target = $("cal-target");
  switch (d.type) {
    case "phase_changed": {
      if (d.phase === "training") {
        showChip("Look at each dot as it appears", 2200);
      } else if (d.phase === "validating") {
        showChip("Validation points", 1600);
      } else if (d.phase === "fitting") {
        showChip("Fitting calibration…", 1200);
      }
      break;
    }
    case "framing_progress": {
      if (d.hint) {
        showChip(d.hint, 1600);
      } else if (d.stable_ms > 0 && d.stable_ms < d.required_ms) {
        showChip("Hold still — checking your face", 900);
      }
      break;
    }
    case "point_started": {
      const sx = d.u * window.innerWidth;
      const sy = d.v * window.innerHeight;
      place(target, sx, sy);
      target.classList.remove("hidden", "pulse");
      void target.offsetWidth;
      target.classList.add("pulse");
      showChip(
        d.phase === "validating"
          ? `Check point ${d.index + 1} of ${d.total}`
          : `Point ${d.index + 1} of ${d.total}`,
        1100
      );
      break;
    }
    case "point_retry": {
      showChip("Not enough samples — retrying point", 1300);
      break;
    }
    case "fit_completed": {
      showChip("Fitting calibration…", 900);
      break;
    }
    case "completed": {
      target.classList.add("hidden");
      showChip(`Calibration ${d.status}`, 2000);
      break;
    }
    case "failed": {
      target.classList.add("hidden");
      showChip(`Calibration failed: ${d.reason}`, 3000);
      break;
    }
    default:
      break;
  }
}

initDwellArc();
listen("heimdall://event", (event) => {
  const payload = event.payload;
  if (!payload || typeof payload !== "object") return;
  const variant = Object.keys(payload)[0];
  if (!variant) return;
  handleEvent(variant, payload[variant]);
});
