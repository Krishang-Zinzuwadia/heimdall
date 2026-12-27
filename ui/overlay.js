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
  ["reticle", "dwell", "click-pulse", "cal-target", "frame"].forEach((id) =>
    $(id).classList.add("hidden")
  );
  $("frame").classList.remove("paused", "calibrating");
  dwellActive = false;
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
        showChip("Eyes active — demo session", 1300);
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
      const reticle = $("reticle");
      const pt = toScreen(target.x, target.y);
      place(reticle, pt.sx, pt.sy);
      reticle.classList.remove("hidden");
      reticle.classList.toggle("fixated", !!target.fixation);
      if (dwellActive) {
        place($("dwell"), pt.sx, pt.sy);
      }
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
