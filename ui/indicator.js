// Heimdall always-on-top status pill: tells you at a glance whether the
// product is armed/active. Consumes `heimdall://event` and syncs from
// `get_status` on load.

const $ = (id) => document.getElementById(id);

const STATE = {
  disarmed: { label: "HEIMDALL · OFF", cls: "off" },
  arming: { label: "HEIMDALL · ARMING", cls: "busy" },
  calibrating: { label: "HEIMDALL · CALIBRATING", cls: "busy" },
  tracking: { label: "HEIMDALL · ACTIVE", cls: "active" },
  paused: { label: "HEIMDALL · PAUSED", cls: "paused" },
  disarming: { label: "HEIMDALL · STOPPING", cls: "off" },
  fault: { label: "HEIMDALL · FAULT", cls: "fault" },
};

let flashTimer = null;

function setState(name) {
  const key = String(name ?? "").toLowerCase();
  const cfg = STATE[key] || STATE.disarmed;
  const pill = $("pill");
  pill.dataset.state = cfg.cls;
  $("label").textContent = cfg.label;
}

function flashDetail(text, ms = 1200) {
  const pill = $("pill");
  $("detail").textContent = text;
  pill.classList.remove("flash");
  void pill.offsetWidth;
  pill.classList.add("flash");
  clearTimeout(flashTimer);
  flashTimer = setTimeout(() => {
    $("detail").textContent = "";
    pill.classList.remove("flash");
  }, ms);
}

function handle(variant, d) {
  switch (variant) {
    case "StateChanged": {
      const st = String(d.state ?? "").toLowerCase();
      setState(st);
      if (st === "tracking") {
        flashDetail("eyes active", 1300);
      }
      break;
    }
    case "Click": {
      const gesture = String(d.gesture ?? "").replace("_", " ");
      flashDetail(`${gesture} click`, 1100);
      break;
    }
    case "FaceLost": {
      $("detail").textContent = "face lost";
      break;
    }
    case "FaceReacquired": {
      $("detail").textContent = "";
      break;
    }
    case "Intent": {
      if (d.type === "blink_ignored") {
        $("detail").textContent = "blink ignored";
      } else if (d.type === "pointer_freeze" && d.frozen) {
        $("detail").textContent = "blink…";
      } else if (d.type === "pointer_freeze" && !d.frozen) {
        $("detail").textContent = "";
      }
      break;
    }
    case "Error": {
      flashDetail("error", 2200);
      break;
    }
    default:
      break;
  }
}

async function boot() {
  if (!window.__TAURI__) return;
  await window.__TAURI__.event.listen("heimdall://event", (event) => {
    const payload = event.payload;
    if (!payload || typeof payload !== "object") return;
    const variant = Object.keys(payload)[0];
    if (variant) handle(variant, payload[variant]);
  });
  try {
    const status = await window.__TAURI__.core.invoke("get_status");
    setState(status.state);
  } catch (_) {
    /* ignore: default OFF is safe */
  }
}

boot();
