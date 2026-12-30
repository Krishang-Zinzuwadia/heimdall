// Heimdall desktop UI controller: talks to the Rust shell via Tauri commands
// and renders the live `heimdall://event` stream (state, pointer, dwell, clicks,
// calibration, blink setup, errors).

const invoke = window.__TAURI__.core.invoke;
const listen = window.__TAURI__.event.listen;

const $ = (id) => document.getElementById(id);
const MAX_FEED = 150;

let currentStatus = null;
let refreshScheduled = false;
let onboardingDismissed = false;
let onboardingShown = false;
let clicks = [];
let diagJsonCache = "";

// --- small utilities ------------------------------------------------------

function norm(value) {
  return String(value ?? "").toLowerCase();
}

function cap(value) {
  const text = String(value ?? "");
  return text ? text.charAt(0).toUpperCase() + text.slice(1) : "";
}

function fmt(value, digits = 2) {
  const n = Number(value);
  return Number.isFinite(n) ? n.toFixed(digits) : "—";
}

function stateClass(state) {
  return "state-" + norm(state).replace(/_/g, "-");
}

function stateLabel(state) {
  return String(state ?? "")
    .replace(/_/g, " ")
    .replace(/\b\w/g, (c) => c.toUpperCase());
}

function labelGesture(gesture) {
  const g = norm(gesture);
  if (g === "long_blink") return "long blink";
  if (g === "wink") return "wink";
  return g || "click";
}

function toast(message) {
  const el = $("toast");
  el.textContent = String(message);
  el.classList.remove("hidden");
  clearTimeout(toast._timer);
  toast._timer = setTimeout(() => el.classList.add("hidden"), 2800);
}

function setActivity(text) {
  $("activity-status").textContent = text;
}

function scheduleRefresh(delay = 140) {
  if (refreshScheduled) return;
  refreshScheduled = true;
  setTimeout(async () => {
    refreshScheduled = false;
    try {
      await refreshStatus();
      if (activeTab() === "diagnostics") await refreshDiagnostics();
    } catch (_) {
      /* ignore transient refresh errors */
    }
  }, delay);
}

function activeTab() {
  const tab = document.querySelector(".tab.active");
  return tab ? tab.dataset.tab : "session";
}

function switchTab(name) {
  document.querySelectorAll(".tab").forEach((tab) => {
    tab.classList.toggle("active", tab.dataset.tab === name);
  });
  document.querySelectorAll(".tab-panel").forEach((panel) => {
    panel.classList.toggle("active", panel.id === "tab-" + name);
  });
  if (name === "diagnostics") refreshDiagnostics().catch((err) => toast(String(err)));
  if (name === "settings") refreshSettings().catch((err) => toast(String(err)));
}

// --- status & rendering ---------------------------------------------------

async function refreshStatus() {
  const status = await invoke("get_status");
  renderStatus(status);
}

function isArmedState(state) {
  const st = norm(state);
  return ["arming", "calibrating", "tracking", "paused", "disarming"].includes(st);
}

function renderStatus(s) {
  currentStatus = s;
  $("version").textContent = "v" + s.version;

  const pill = $("state-pill");
  const st = norm(s.state);
  pill.textContent = stateLabel(st);
  pill.className = "pill " + stateClass(st);

  // Backend badge (LIVE vs DEMO) and the live notice banner.
  const backendLive = norm(s.backend) !== "demo";
  const badge = $("backend-badge");
  badge.textContent = backendLive ? "live" : "demo";
  badge.className = "badge " + (backendLive ? "live" : "demo");
  const notice = $("live-notice");
  if (s.live_error) {
    notice.textContent = "Live backend problem: " + s.live_error;
    notice.classList.remove("hidden");
  } else {
    notice.classList.add("hidden");
  }

  const armed = isArmedState(s.state);
  const busy = !!s.demo_running || !!s.blink_running;
  $("session-state").textContent =
    stateLabel(st) + (s.demo_running ? " · demo running" : s.blink_running ? " · blink setup running" : "");
  $("session-hint").textContent = armed
    ? "Look at the screen — dwell or long-blink to click. Press the chord or Esc to disarm."
    : s.live_error
    ? "Live backend problem — see the notice above. The demo still works."
    : "Arm a live gaze session with your chord, or start one below.";

  const chip = (id, text, cls) => {
    const el = $(id);
    el.textContent = text;
    el.className = "chip" + (cls ? " " + cls : "");
  };
  chip("chip-backend", backendLive ? "LIVE · webcam + ONNX" : "DEMO · scripted", backendLive ? "ok" : "");
  chip("chip-models", s.models_verified ? `models verified (${s.model_summary})` : s.model_summary || "model problem", s.models_verified ? "ok" : "bad");
  chip("chip-camera", s.camera_info || "no camera", s.camera_info ? "" : "bad");
  chip("chip-listener", s.listener_active ? "hotkey listener active" : "hotkey listener off", s.listener_active ? "ok" : "bad");
  chip("chip-live-thread", s.live_thread_alive ? "live runtime alive" : "live runtime stopped", s.live_thread_alive ? "ok" : "bad");
  chip("chip-blink", s.blink_running ? "blink setup running" : "blink setup idle", s.blink_running ? "ok" : "");
  const bias = s.cursor_bias_px;
  $("trim-offset").textContent = bias
    ? `offset (${bias[0] >= 0 ? "+" : ""}${Math.round(bias[0])}, ${bias[1] >= 0 ? "+" : ""}${Math.round(bias[1])}) px`
    : "";
  $("session-epoch").textContent = String(s.epoch);
  $("session-frames").textContent = String(s.frames_processed);
  $("session-clicks").textContent = String(s.clicks_injected);

  const cal = s.calibration;
  if (cal) {
    $("cal-empty").classList.add("hidden");
    $("cal-details").classList.remove("hidden");
    $("cal-status").textContent = cap(norm(cal.status)) + (cal.valid ? " · valid" : " · stale/invalid");
    $("cal-profile-status").textContent = cap(norm(cal.profile_status));
    $("cal-median").textContent = fmt(cal.median_deg) + "°";
    $("cal-p90").textContent = fmt(cal.p90_deg) + "°";
    $("cal-max").textContent = fmt(cal.max_deg) + "°";
    $("cal-samples").textContent = String(cal.sample_count);
    $("cal-display").textContent = cal.display_id || "—";
    $("cal-created").textContent = cal.created_at || "—";
    $("cal-fingerprint").textContent = cal.fingerprint || "—";
    $("session-cal").textContent = cal.valid
      ? `${cap(norm(cal.status))} · median ${fmt(cal.median_deg)}°, p90 ${fmt(cal.p90_deg)}°`
      : "stale or invalid — recalibrate";
  } else {
    $("cal-empty").classList.remove("hidden");
    $("cal-details").classList.add("hidden");
    $("session-cal").textContent = "not calibrated";
  }
  $("cal-pending").classList.toggle("hidden", !s.has_pending_calibration);

  const intent = s.intent_profile;
  if (intent) {
    $("blink-empty").classList.add("hidden");
    $("blink-details").classList.remove("hidden");
    $("blink-min").textContent = `${intent.intent_blink_min_ms} ms`;
    $("blink-max").textContent = `${intent.intent_blink_max_ms} ms`;
    $("blink-wink").textContent = intent.wink_passed ? "yes" : "no";
    $("blink-dwell-only").textContent = intent.dwell_only ? "yes" : "no";
    const median = intent.natural_blink_median_ms != null ? `${intent.natural_blink_median_ms} ms` : "—";
    const p99 = intent.natural_blink_p99_ms != null ? `${intent.natural_blink_p99_ms} ms` : "—";
    $("blink-natural").textContent = `${median} / ${p99}`;
    $("blink-trials").textContent = intent.trial_durations_ms && intent.trial_durations_ms.length
      ? intent.trial_durations_ms.join(", ")
      : "—";
    $("blink-rc-config").textContent = intent.wink_passed_in_config ? "Wink" : "Off";
  } else {
    $("blink-empty").classList.remove("hidden");
    $("blink-details").classList.add("hidden");
  }

  $("prof-data-dir").textContent = s.data_dir;
  $("prof-config-file").textContent = s.config_file;
  $("prof-cal").textContent = cal
    ? `${cap(norm(cal.status))} · ${cal.valid ? "valid" : "stale"}`
    : "none";
  $("prof-intent").textContent = intent
    ? `present · min ${intent.intent_blink_min_ms} ms · wink ${intent.wink_passed ? "ok" : "not tested"}`
    : "none";

  $("btn-start-live").disabled = busy || armed || !!s.live_error;
  $("btn-start-demo").disabled = busy || armed;
  $("btn-stop-session").disabled = false;
  $("btn-recalibrate").disabled = busy;
  $("btn-recalibrate-live").disabled = busy || armed || !!s.live_error;
  $("btn-run-blink-setup").disabled = busy;
  $("btn-run-blink-live").disabled = busy || armed || !!s.live_error;

  updateOnboarding();
}

async function refreshSettings() {
  const s = await invoke("get_settings");
  $("s-chord").value = s.chord || "";
  $("s-chord").placeholder = s.platform_default_chord || "Fn+Space";
  $("s-mode").value = s.mode;
  $("s-arm-grace").value = s.arm_grace_ms;
  $("s-gaze-valid").value = s.gaze_valid_required_ms;
  $("s-face-lost").value = s.face_lost_disarm_ms;
  $("s-dwell").value = s.dwell_ms;
  $("s-cooldown").value = s.click_cooldown_ms;
  $("s-rearm").value = s.rearm_move_deg;
  $("s-blink-min").value = s.intent_blink_min_ms;
  $("s-blink-max").value = s.intent_blink_max_ms;
  $("s-wink-min").value = s.wink_min_ms;
  $("s-right-click").value = s.right_click;
  $("s-deadband").value = s.deadband_deg;
  $("s-smoothing").value = s.smoothing;
  $("s-preempt").value = s.mouse_preempt_px;
  $("s-fps").value = s.vision_fps;
  $("s-model").value = s.vision_model;
  $("s-overlay").checked = !!s.overlay_enabled;
  $("s-debug").checked = !!s.debug_recording;
  $("s-camera-width").value = s.camera_width;
  $("s-camera-height").value = s.camera_height;
  $("s-camera-fps").value = s.camera_fps;
  $("settings-hint").textContent = `Platform default chord: ${s.platform_default_chord}`;
  await populateCameras(s.camera_index);
}

/// Populates the camera <select> from `list_cameras`, selecting `selectedIndex`.
async function populateCameras(selectedIndex) {
  const select = $("s-camera-index");
  select.textContent = "";
  let cameras = [];
  try {
    cameras = await invoke("list_cameras");
  } catch (err) {
    // Enumeration can fail without a camera; keep a manual index option.
    cameras = [];
  }
  const indices = cameras.length
    ? cameras.map((entry) => Number(entry.split(":")[0]))
    : [0];
  indices.forEach((index) => {
    const option = document.createElement("option");
    option.value = String(index);
    option.textContent = cameras.length
      ? cameras.find((c) => Number(c.split(":")[0]) === index) || String(index)
      : `Camera ${index}`;
    select.appendChild(option);
  });
  select.value = String(indices.includes(Number(selectedIndex)) ? Number(selectedIndex) : indices[0]);
}

function settingsInputFromForm() {
  const num = (id) => Number($(id).value);
  return {
    chord: $("s-chord").value,
    mode: $("s-mode").value,
    arm_grace_ms: Math.round(num("s-arm-grace")),
    gaze_valid_required_ms: Math.round(num("s-gaze-valid")),
    face_lost_disarm_ms: Math.round(num("s-face-lost")),
    dwell_ms: Math.round(num("s-dwell")),
    click_cooldown_ms: Math.round(num("s-cooldown")),
    rearm_move_deg: num("s-rearm"),
    intent_blink_min_ms: Math.round(num("s-blink-min")),
    intent_blink_max_ms: Math.round(num("s-blink-max")),
    wink_min_ms: Math.round(num("s-wink-min")),
    right_click: $("s-right-click").value,
    deadband_deg: num("s-deadband"),
    smoothing: $("s-smoothing").value,
    mouse_preempt_px: num("s-preempt"),
    vision_fps: Math.round(num("s-fps")),
    vision_model: $("s-model").value,
    overlay_enabled: $("s-overlay").checked,
    debug_recording: $("s-debug").checked,
    camera_index: Number($("s-camera-index").value || 0),
    camera_width: Math.round(num("s-camera-width")),
    camera_height: Math.round(num("s-camera-height")),
    camera_fps: Math.round(num("s-camera-fps")),
  };
}

async function refreshDiagnostics() {
  const d = await invoke("get_diagnostics");
  const s = d.status;
  $("diag-state").textContent = `${stateLabel(norm(s.state))} (epoch ${s.epoch})`;
  $("diag-backend").textContent = norm(s.backend) !== "demo" ? "live" : "demo";
  $("diag-vision").textContent = d.vision_name;
  $("diag-pointer-backend").textContent = d.pointer_backend || "—";
  $("diag-models").textContent =
    s.models_verified ? `verified (${(d.model_status && d.model_status.models || []).length} model(s))` : s.model_summary || "problem";
  $("diag-camera").textContent = s.camera_info || "—";
  $("diag-listener").textContent = d.listener || "—";
  $("diag-live-thread").textContent = s.live_thread_alive ? "alive" : "stopped";
  $("diag-live-error").textContent = s.live_error || "none";
  $("diag-platform").textContent = d.platform;
  $("diag-version").textContent = d.version;
  $("diag-pointer").textContent = `${d.pointer_actions} / ${d.pointer_clicks}`;
  $("diag-blink-phase").textContent = d.blink_setup_phase || "idle";
  $("diag-perf").textContent = d.performance
    ? `${d.performance.level} · ${d.performance.level_name} (avg ${fmt(d.performance.avg_frame_ms, 1)} ms)`
    : "—";
  $("diag-overlay-ct").textContent = d.overlay.click_through_ok ? "OK" : "FAILED";
  $("diag-overlay-cap").textContent = d.overlay.capture_excluded ? "excluded" : "not excluded";
  $("diag-overlay-msg").textContent = d.overlay.message;
  $("diag-displays").textContent = s.displays
    .map(
      (x) =>
        `#${x.id} ${x.name} ${Math.round(x.width)}x${Math.round(x.height)} @ (${Math.round(x.x)},${Math.round(
          x.y
        )}) scale ${x.scale}${x.active ? " [active]" : ""}`
    )
    .join("\n");
  diagJsonCache = JSON.stringify(d, null, 2);
  $("diag-json").textContent = diagJsonCache;
}

// --- event feed & live event handling ------------------------------------

function appendFeed(variant, data) {
  const feed = $("event-feed");
  if (feed.dataset.empty !== "false") {
    feed.textContent = "";
    feed.dataset.empty = "false";
  }
  const line = document.createElement("div");
  const cls = variant === "Click" ? " click" : variant === "StateChanged" ? " state" : variant === "Error" ? " err" : "";
  line.className = "ev" + cls;
  const ts = data && (data.ts_ms ?? (data.target && data.target.ts_ms));
  line.textContent = `${ts != null ? `[${ts}ms] ` : ""}${formatEventLine(variant, data)}`;
  feed.prepend(line);
  while (feed.childElementCount > MAX_FEED) {
    feed.lastElementChild.remove();
  }
}

function formatEventLine(variant, d) {
  switch (variant) {
    case "StateChanged":
      return `state → ${stateLabel(norm(d.state))} (epoch ${d.epoch}${d.reason ? ", " + d.reason : ""})`;
    case "PointerMoved":
      return `pointer (${Math.round(d.target.x)}, ${Math.round(d.target.y)})${d.target.fixation ? " · fixated" : ""}`;
    case "Click":
      return `CLICK ${d.button} via ${d.gesture} at (${Math.round(d.x)}, ${Math.round(d.y)})`;
    case "ClickSuppressed":
      return `click suppressed (${d.gesture}): ${d.reason}`;
    case "Intent":
      return `intent: ${d.type}${d.progress != null ? " " + Math.round(d.progress * 100) + "%" : ""}${
        d.reason ? " · " + d.reason : ""
      }${d.kind ? " · " + d.kind : ""}`;    case "Calibration":
      return `calibration: ${calibrationEventText(d)}`;
    case "CalibrationCompleted":
      return `calibration ${cap(norm(d.status))} — median ${fmt(d.median_deg)}°, p90 ${fmt(d.p90_deg)}°`;
    case "BlinkSetup":
      return `blink setup: ${blinkSetupText(d)}`;
    case "FaceLost":
      return "face lost — paused";
    case "FaceReacquired":
      return "face reacquired — tracking";
    case "MouseOverride":
      return "mouse override active";
    case "QualityHint":
      return "hint: " + d.hint;
    case "Error":
      return "error: " + d.message;
    case "Log":
      return "log: " + d.message;
    default:
      return variant;
  }
}

function calibrationEventText(d) {
  switch (d.type) {
    case "phase_changed":
      return `phase → ${d.phase}`;
    case "framing_progress":
      return d.hint ? d.hint : `framing ${d.stable_ms}/${d.required_ms} ms`;
    case "point_started":
      return `${d.phase} point ${d.index + 1}/${d.total} at (${(d.u * 100).toFixed(0)}%, ${(d.v * 100).toFixed(0)}%)`;
    case "point_retry":
      return `retry ${d.phase} point ${d.index + 1} (attempt ${d.attempt}, ${d.collected} samples)`;
    case "point_completed":
      return `${d.phase} point ${d.index + 1} collected ${d.collected} samples`;
    case "fit_completed":
      return `fit complete (lambda ${d.lambda})`;
    case "completed":
      return `completed: ${cap(norm(d.status))} (median ${fmt(d.median_deg)}°, p90 ${fmt(d.p90_deg)}°)`;
    case "failed":
      return `failed: ${d.reason}`;
    default:
      return d.type || "event";
  }
}

function blinkSetupText(d) {
  switch (d.type) {
    case "phase_changed":
      return `${d.phase} — ${d.instruction}`;
    case "trial_started":
      return `${d.phase} trial ${d.trial}/${d.total}`;
    case "trial_completed":
      return `trial ${d.trial}/${d.total}: ${d.duration_ms} ms (${d.accepted ? "accepted" : "failed"})`;
    case "completed":
      return `complete — min ${d.intent_blink_min_ms} ms, wink ${d.wink_passed ? "passed" : "not passed"}, dwell-only ${
        d.dwell_only ? "yes" : "no"
      }`;
    case "failed":
      return `failed: ${d.reason}`;
    default:
      return d.type || "event";
  }
}

function handleEventPayload(payload) {
  if (!payload || typeof payload !== "object") return;
  const variant = Object.keys(payload)[0];
  if (!variant) return;
  const d = payload[variant];
  appendFeed(variant, d);

  switch (variant) {
    case "StateChanged": {
      const st = norm(d.state);
      const pill = $("state-pill");
      pill.textContent = stateLabel(st);
      pill.className = "pill " + stateClass(st);
      $("session-state").textContent = stateLabel(st);
      $("session-epoch").textContent = String(d.epoch);
      setActivity(`State → ${stateLabel(st)} (epoch ${d.epoch})${d.reason ? " · " + d.reason : ""}`);
      scheduleRefresh();
      break;
    }
    case "PointerMoved": {
      setActivity(
        `Gaze target (${Math.round(d.target.x)}, ${Math.round(d.target.y)})${
          d.target.fixation ? " · fixated" : ""
        }`
      );
      break;
    }
    case "Click": {
      clicks.push(d);
      renderClicks();
      setActivity(`Click: ${labelGesture(d.gesture)} (${d.button}) at (${Math.round(d.x)}, ${Math.round(d.y)})`);
      toast(`Click: ${labelGesture(d.gesture)} → (${Math.round(d.x)}, ${Math.round(d.y)})`);
      scheduleRefresh(60);
      break;
    }
    case "ClickSuppressed": {
      setActivity(`Click suppressed: ${d.reason}`);
      break;
    }
    case "Intent": {
      if (d.type === "dwell_progress") setActivity(`Dwelling… ${Math.round(d.progress * 100)}%`);
      else if (d.type === "dwell_started") setActivity("Dwell started — hold steady");
      else if (d.type === "dwell_canceled") setActivity("Dwell canceled (" + d.reason + ")");
      else if (d.type === "blink_ignored") setActivity(`Blink ignored (${d.kind}): ${d.reason}`);
      else if (d.type === "pointer_freeze") setActivity(d.frozen ? "Pointer frozen (eyes closed)" : "Eyes open — reacquiring");
      else if (d.type === "state_changed") setActivity(`Intent state → ${d.state}`);
      else if (d.type === "blink_feedback") {
        const held = Math.round(d.duration_ms ?? 0);
        const need = Math.round(d.intent_min_ms ?? 0);
        if (d.kind === "asymmetric_noisy") {
          setActivity(`Blink uneven — one eye weak (${held} ms)`);
        } else {
          setActivity(`Blink ${held} ms — hold ≥ ${need} ms to click`);
        }
      }
      break;
    }
    case "Calibration": {
      const line = calibrationEventText(d);
      $("cal-live").textContent = line;
      setActivity(line);
      break;
    }
    case "CalibrationCompleted": {
      $("cal-live").textContent = `${cap(norm(d.status))} — median ${fmt(d.median_deg)}°, p90 ${fmt(
        d.p90_deg
      )}°`;
      toast(`Calibration ${cap(norm(d.status))}: median ${fmt(d.median_deg)}°, p90 ${fmt(d.p90_deg)}°`);
      scheduleRefresh(60);
      break;
    }
    case "BlinkSetup": {
      const text = blinkSetupText(d);
      $("blink-live").textContent = text;
      setActivity(text);
      if (d.type === "completed") {
        toast(
          `Blink setup complete: min ${d.intent_blink_min_ms} ms${d.dwell_only ? " (dwell-only recommended)" : ""}`
        );
      }
      scheduleRefresh(200);
      break;
    }
    case "FaceLost": {
      setActivity("Face lost — pausing session");
      scheduleRefresh();
      break;
    }
    case "FaceReacquired": {
      setActivity("Face reacquired — resuming");
      scheduleRefresh();
      break;
    }
    case "QualityHint": {
      setActivity("Hint: " + d.hint);
      break;
    }
    case "MouseOverride": {
      setActivity("Mouse override — gaze pointer paused");
      break;
    }
    case "Error": {
      setActivity("Error: " + d.message);
      toast("Error: " + d.message);
      break;
    }
    case "Log": {
      setActivity(d.message);
      break;
    }
    default:
      break;
  }
}

function renderClicks() {
  const list = $("clicks-list");
  list.textContent = "";
  clicks.slice(-12).forEach((click) => {
    const li = document.createElement("li");
    li.textContent = `t=${click.ts_ms} ms · ${labelGesture(click.gesture)} (${click.button}) → (${Math.round(
      click.x
    )}, ${Math.round(click.y)})`;
    list.appendChild(li);
  });
}

// --- onboarding -----------------------------------------------------------

function maybeShowOnboarding() {
  if (onboardingDismissed || onboardingShown || !currentStatus) return;
  const needsCal = !currentStatus.calibration || !currentStatus.calibration.valid;
  const needsBlink = !currentStatus.intent_profile;
  if (needsCal || needsBlink) {
    onboardingShown = true;
    $("onboarding").classList.remove("hidden");
    showOnbStep(1);
  }
  updateOnboarding();
}

function showOnbStep(n) {
  document.querySelectorAll(".onb-step").forEach((step) => {
    step.classList.toggle("hidden", Number(step.dataset.step) !== n);
  });
  document.querySelectorAll("#onb-dots .dot").forEach((dot, idx) => {
    dot.classList.toggle("active", idx === n - 1);
  });
}

function updateOnboarding() {
  if (!currentStatus) return;
  const cal = currentStatus.calibration;
  const calOk = !!(cal && cal.valid);
  const intent = currentStatus.intent_profile;
  $("onb-cal-state").textContent = calOk
    ? `Calibration ready: ${cap(norm(cal.status))} (median ${fmt(cal.median_deg)}°, p90 ${fmt(cal.p90_deg)}°).`
    : cal
    ? "Calibration present but stale or invalid — recalibrate to continue."
    : "No calibration stored yet.";
  $("onb-blink-state").textContent = intent
    ? `Blink profile ready: intentional blink ≥ ${intent.intent_blink_min_ms} ms${
        intent.wink_passed ? ", wink passed" : ""
      }${intent.dwell_only ? ", dwell-only recommended" : ""}.`
    : "No blink profile stored yet.";
  $("onb-next-3").disabled = !calOk;
  $("onb-next-4").disabled = !intent;
}

async function hideOnboarding() {
  onboardingDismissed = true;
  $("onboarding").classList.add("hidden");
}

// --- UI wiring ------------------------------------------------------------

function wireUi() {
  document.querySelectorAll(".tab").forEach((tab) => {
    tab.addEventListener("click", () => switchTab(tab.dataset.tab));
  });

  $("btn-start-live").addEventListener("click", async () => {
    try {
      await invoke("start_live_session");
      setActivity("Live session arming — look at the screen (camera opens while armed)…");
      scheduleRefresh(200);
    } catch (err) {
      toast(String(err));
    }
  });

  $("btn-start-demo").addEventListener("click", async () => {
    try {
      await invoke("start_demo_session");
      setActivity("Demo session starting…");
      scheduleRefresh(200);
    } catch (err) {
      toast(String(err));
    }
  });

  $("btn-stop-session").addEventListener("click", async () => {
    try {
      await invoke("stop_session");
      setActivity("Stop requested — disarming");
      scheduleRefresh(200);
    } catch (err) {
      toast(String(err));
    }
  });

  $("btn-recalibrate-live").addEventListener("click", async () => {
    try {
      await invoke("recalibrate_live");
      setActivity("Live calibration starting — watch the overlay dots…");
      switchTab("calibration");
      scheduleRefresh(200);
    } catch (err) {
      toast(String(err));
    }
  });

  $("btn-run-blink-live").addEventListener("click", async () => {
    try {
      await invoke("run_blink_setup_live");
      $("blink-live").textContent = "Live blink setup starting (camera opens ~30 s)…";
      scheduleRefresh(200);
    } catch (err) {
      toast(String(err));
    }
  });

  $("btn-refresh-cameras").addEventListener("click", async () => {
    try {
      const current = Number($("s-camera-index").value || 0);
      await populateCameras(current);
      toast("Camera list refreshed");
    } catch (err) {
      toast(String(err));
    }
  });

  // Cursor trim: click nudges 20 px; holding a button repeats. Applies live
  // to an armed session and persists per display.
  const TRIM_REPEAT_MS = 180;
  document.querySelectorAll("#trim-pad [data-trim]").forEach((button) => {
    let timer = null;
    const [dx, dy] = button.dataset.trim.split(",").map(Number);
    const nudge = async () => {
      try {
        const status = await invoke("nudge_cursor", { dx, dy });
        renderStatus(status);
      } catch (err) {
        toast(String(err));
      }
    };
    button.addEventListener("mousedown", (event) => {
      event.preventDefault();
      nudge();
      timer = setInterval(nudge, TRIM_REPEAT_MS);
    });
    ["mouseup", "mouseleave", "blur"].forEach((kind) =>
      button.addEventListener(kind, () => clearInterval(timer))
    );
  });
  $("btn-trim-reset").addEventListener("click", async () => {
    try {
      const status = await invoke("reset_cursor_bias");
      renderStatus(status);
      toast("Cursor trim reset");
    } catch (err) {
      toast(String(err));
    }
  });

  $("btn-clear-activity").addEventListener("click", () => {
    clicks = [];
    renderClicks();
    $("event-feed").textContent = "No events yet.";
    $("event-feed").dataset.empty = "true";
    setActivity("Activity cleared.");
  });

  $("btn-recalibrate").addEventListener("click", async () => {
    try {
      await invoke("recalibrate");
      setActivity("Calibration demo starting…");
      switchTab("calibration");
      scheduleRefresh(200);
    } catch (err) {
      toast(String(err));
    }
  });

  $("btn-accept-cal").addEventListener("click", async () => {
    try {
      await invoke("accept_calibration", { accept: true });
      toast("Calibration accepted");
      await refreshStatus();
    } catch (err) {
      toast(String(err));
    }
  });

  $("btn-reject-cal").addEventListener("click", async () => {
    try {
      await invoke("accept_calibration", { accept: false });
      toast("Calibration rejected");
      await refreshStatus();
    } catch (err) {
      toast(String(err));
    }
  });

  $("btn-delete-cal").addEventListener("click", async () => {
    try {
      const status = await invoke("delete_calibration");
      renderStatus(status);
      toast("Calibration deleted");
    } catch (err) {
      toast(String(err));
    }
  });

  $("btn-rollback-cal").addEventListener("click", async () => {
    try {
      const status = await invoke("rollback_calibration");
      renderStatus(status);
      toast("Rolled back to the previous calibration");
    } catch (err) {
      toast(String(err));
    }
  });

  $("btn-run-blink-setup").addEventListener("click", async () => {
    try {
      await invoke("run_blink_setup_demo");
      $("blink-live").textContent = "Blink setup starting…";
      scheduleRefresh(200);
    } catch (err) {
      toast(String(err));
    }
  });

  $("btn-delete-intent").addEventListener("click", async () => {
    try {
      const status = await invoke("delete_intent_profile");
      renderStatus(status);
      toast("Blink profile deleted");
    } catch (err) {
      toast(String(err));
    }
  });

  $("settings-form").addEventListener("submit", async (event) => {
    event.preventDefault();
    try {
      const status = await invoke("save_settings", { input: settingsInputFromForm() });
      renderStatus(status);
      await refreshSettings();
      toast("Settings saved");
    } catch (err) {
      toast("Settings rejected: " + err);
    }
  });

  $("btn-reset-settings").addEventListener("click", async () => {
    try {
      const status = await invoke("reset_settings");
      renderStatus(status);
      await refreshSettings();
      toast("Settings reset to defaults");
    } catch (err) {
      toast(String(err));
    }
  });

  $("btn-del-all").addEventListener("click", async () => {
    if (!window.confirm("Delete all Heimdall data (settings, calibration, blink profile, logs) from this device?")) {
      return;
    }
    try {
      const status = await invoke("delete_all_data");
      renderStatus(status);
      await refreshSettings();
      toast("All Heimdall data deleted");
    } catch (err) {
      toast(String(err));
    }
  });

  $("btn-prof-delete-cal").addEventListener("click", () => $("btn-delete-cal").click());
  $("btn-prof-rollback").addEventListener("click", () => $("btn-rollback-cal").click());
  $("btn-prof-delete-intent").addEventListener("click", () => $("btn-delete-intent").click());
  $("btn-prof-refresh").addEventListener("click", () => {
    refreshStatus().catch((err) => toast(String(err)));
  });

  $("btn-refresh-diag").addEventListener("click", () => {
    refreshDiagnostics().catch((err) => toast(String(err)));
  });

  $("btn-copy-diag").addEventListener("click", async () => {
    try {
      if (navigator.clipboard && navigator.clipboard.writeText) {
        await navigator.clipboard.writeText(diagJsonCache);
        toast("Diagnostics JSON copied");
      } else {
        toast("Clipboard unavailable — copy from the Diagnostics JSON panel");
      }
    } catch (err) {
      toast("Copy failed: " + err);
    }
  });

  // Onboarding buttons
  $("onb-skip").addEventListener("click", hideOnboarding);
  $("onb-next-1").addEventListener("click", () => showOnbStep(2));
  $("onb-next-2").addEventListener("click", () => showOnbStep(3));
  $("onb-next-3").addEventListener("click", () => showOnbStep(4));
  $("onb-next-4").addEventListener("click", () => showOnbStep(5));
  $("onb-finish").addEventListener("click", async () => {
    await hideOnboarding();
    switchTab("session");
  });
  $("onb-run-cal").addEventListener("click", async () => {
    try {
      await invoke("recalibrate_live");
      setActivity("Live calibration starting — watch the overlay dots…");
    } catch (err) {
      toast(String(err));
    }
  });
  $("onb-run-cal-demo").addEventListener("click", async () => {
    try {
      await invoke("start_demo_session");
      setActivity("Calibration demo starting (watch the overlay)…");
    } catch (err) {
      toast(String(err));
    }
  });
  $("onb-run-blink").addEventListener("click", async () => {
    try {
      await invoke("run_blink_setup_live");
      $("blink-live").textContent = "Live blink setup starting (camera opens ~30 s)…";
    } catch (err) {
      toast(String(err));
    }
  });
  $("onb-run-blink-demo").addEventListener("click", async () => {
    try {
      await invoke("run_blink_setup_demo");
      $("blink-live").textContent = "Blink setup starting…";
    } catch (err) {
      toast(String(err));
    }
  });
  $("onb-run-practice").addEventListener("click", async () => {
    try {
      await invoke("start_live_session");
      setActivity("Live practice session starting…");
    } catch (err) {
      toast(String(err));
    }
  });
  $("onb-run-practice-demo").addEventListener("click", async () => {
    try {
      await invoke("start_demo_session");
      setActivity("Practice demo session starting…");
    } catch (err) {
      toast(String(err));
    }
  });
}

async function boot() {
  wireUi();
  await listen("heimdall://event", (event) => handleEventPayload(event.payload));
  await listen("heimdall://toast", (event) => toast(String(event.payload)));
  await listen("heimdall://live-error", () => scheduleRefresh(60));
  await listen("heimdall://demo-finished", async (event) => {
    await refreshStatus();
    if (event.payload === "blink_setup") switchTab("blink");
    if (activeTab() === "diagnostics") {
      try {
        await refreshDiagnostics();
      } catch (_) {
        /* ignore */
      }
    }
  });
  await refreshStatus();
  await refreshSettings();
  maybeShowOnboarding();
  setInterval(async () => {
    if (activeTab() === "diagnostics") {
      try {
        await refreshDiagnostics();
      } catch (_) {
        /* ignore */
      }
    }
  }, 2500);
}

boot().catch((err) => {
  console.error(err);
  toast("Boot error: " + err);
});
