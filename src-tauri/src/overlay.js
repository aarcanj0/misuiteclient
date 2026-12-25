// Mi Suite overlay — injected into https://us.i.mi.com/ on every navigation.

(() => {
  "use strict";
  if (window !== window.top) return; // never inject overlay into child iframes
  if (window.__MISUITE_OVERLAY__) return;
  window.__MISUITE_OVERLAY__ = true;

  // Local custom error page: keep only the top control bar / window controls.
  const IS_ERROR_PAGE = location.hostname === "tauri.localhost" && location.pathname === "/error.html";

  const HOME_URL = "https://us.i.mi.com/";
  const OVERLAY_ID = "misuite-overlay";
  const STYLE_ID = "misuite-overlay-style";
  const PROGRESS_ID = "misuite-progress";
  const VEIL_ID = "misuite-reveal-veil";
  const UPDATE_BANNER_ID = "misuite-update-banner";
  const ALIVE_STYLE_ID = "misuite-alive-page-style";
  const ACCENT = "#ff6900";

  // Physics-derived spring curves (Chromium native CSS linear() easing).
  const SPRING_BUBBLE = "linear(0, 0.122, 0.371, 0.628, 0.833, 0.968, 1.04, 1.066, 1.065, 1.05, 1.032, 1.016, 1.005, 0.999, 0.996, 0.995, 0.996, 0.997, 0.999, 0.999, 1)";
  const SPRING_LIQUID = "linear(0, 0.089, 0.274, 0.474, 0.65, 0.787, 0.884, 0.947, 0.985, 1.005, 1.013, 1.015, 1.014, 1.011, 1.008, 1.005, 1.003, 1.002, 1.001, 1)";
  const SPRING_SOFT = SPRING_LIQUID;
  const SPRING_BOUNCY = SPRING_BUBBLE;

  // Reserve a slim band at the top for the client controls so the site's
  // own header/logo starts below them instead of underneath the buttons.
  try { document.documentElement.classList.add("misuite-spaced"); } catch (e) { /* noop */ }

  /* ---------- IPC to the Rust shell ---------- */
  async function invoke(cmd, args) {
    if (window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke) {
      return window.__TAURI_INTERNALS__.invoke(cmd, args || {});
    }
    if (window.__TAURI__ && window.__TAURI__.core && window.__TAURI__.core.invoke) {
      return window.__TAURI__.core.invoke(cmd, args || {});
    }
    throw new Error("Tauri IPC unavailable");
  }

  let ipcWarned = false;
  async function sendAction(action, extra) {
    try {
      const res = await invoke("overlay_action", Object.assign({ action }, extra || {}));
      return res;
    } catch (err) {
      if (!ipcWarned) { ipcWarned = true; console.warn("[MiSuiteClient] overlay IPC failed:", err); }
      showToast("Mi Suite: falha ao enviar o comando (" + action + "). Recarregue a página se persistir.");
      if (action === "back") history.back();
      else if (action === "home") location.href = HOME_URL;
      else if (action === "navigate" && extra && extra.url) location.href = extra.url;
      return undefined;
    }
  }

  /* ---------- Icons (explicit white stroke, independent of inherited color) ---------- */
  const svg = (path) =>
    `<svg viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${path}</svg>`;
  const ICONS = {
    back: svg('<path d="M15 5l-7 7 7 7"/>'),
    home: svg('<path d="M4 11.5 12 4l8 7.5"/><path d="M6.5 9.5V20h11V9.5"/><path d="M10 20v-5h4v5"/>'),
    gear: svg('<path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15-.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z"/><circle cx="12" cy="12" r="3"/>'),
    min: svg('<path d="M5 12h14"/>'),
    close: svg('<path d="M6 6l12 12M18 6L6 18"/>'),
  };

  const CSS = `
    html.misuite-spaced body{padding-top:60px!important}
    #${OVERLAY_ID}{position:fixed!important;top:0;left:0;right:0;height:60px;z-index:2147483647;
      display:flex!important;align-items:flex-start;justify-content:space-between;
      padding:10px 10px 0 10px;box-sizing:border-box;
      pointer-events:none!important;font-family:"MiSans","Segoe UI",system-ui,sans-serif;
      -webkit-user-select:none;user-select:none}
    #${OVERLAY_ID} .ms-drag{position:absolute;top:0;left:0;right:0;height:60px;pointer-events:auto!important;cursor:grab}
    #${OVERLAY_ID} .ms-drag:active{cursor:grabbing}
    #${OVERLAY_ID} .ms-group{display:flex;align-items:center;gap:8px;padding:0;
      background:transparent!important;border:0!important;box-shadow:none!important;
      backdrop-filter:none!important;-webkit-backdrop-filter:none!important;
      pointer-events:auto!important;position:relative;z-index:1}
    #${OVERLAY_ID} .ms-btn{pointer-events:auto!important;appearance:none;position:relative;
      background-color:rgba(36,36,44,.86)!important;background-image:none!important;color:#ffffff!important;
      backdrop-filter:none!important;-webkit-backdrop-filter:none!important;
      border:1px solid rgba(255,255,255,.17)!important;
      width:36px!important;height:34px!important;margin:0!important;display:inline-flex!important;
      align-items:center!important;justify-content:center!important;
      cursor:pointer!important;padding:0!important;border-radius:12px!important;
      box-shadow:0 6px 20px -8px rgba(0,0,0,.28),inset 0 1px 0 rgba(255,255,255,.18)!important;
      opacity:1;transition:transform .5s ${SPRING_BUBBLE},filter .25s ease,box-shadow .3s ease}
    #${OVERLAY_ID} .ms-btn svg{width:17px!important;height:17px!important;pointer-events:none;
      stroke:#ffffff!important;fill:none!important;color:#ffffff!important;transition:transform .5s ${SPRING_BUBBLE}}
    #${OVERLAY_ID} .ms-btn:hover{background-color:rgba(36,36,44,.86)!important;color:#ffffff!important;
      filter:brightness(1.12);transform:scale(1.05);
      box-shadow:0 8px 20px -8px rgba(0,0,0,.26),0 0 0 3px rgba(255,255,255,.05),inset 0 1px 0 rgba(255,255,255,.22)!important}
    #${OVERLAY_ID} .ms-btn:hover svg{transform:scale(1.02)}
    #${OVERLAY_ID} .ms-btn:active{background-color:rgba(36,36,44,.86)!important;color:#ffffff!important;
      filter:brightness(.98);transform:scale(.94);transition-duration:.09s,.09s,.1s}
    #${OVERLAY_ID} .ms-btn:active svg{transform:scale(.98)}
    #${OVERLAY_ID} .ms-btn.ms-close:hover,#${OVERLAY_ID} .ms-btn.ms-close:active{
      background-color:rgba(36,36,44,.86)!important;color:#ffffff!important}
    #${OVERLAY_ID} .ms-btn.ms-close:hover{filter:brightness(1.12);transform:scale(1.05)}
    #${OVERLAY_ID} .ms-btn.ms-close:active{filter:brightness(.98);transform:scale(.94)}
    /* Update dot on the settings gear */
    #${OVERLAY_ID} .ms-update-dot{position:absolute;top:4px;right:4px;width:8px;height:8px;border-radius:50%;
      background:${ACCENT};box-shadow:0 0 0 1.5px rgba(20,20,26,.85),0 0 8px rgba(255,105,0,.85);
      opacity:0;transform:scale(.2);pointer-events:none;
      transition:opacity .25s ease,transform .55s ${SPRING_BOUNCY}}
    #${OVERLAY_ID} .ms-update-dot.on{opacity:1;transform:scale(1)}
    /* Never let background or icon colors transition from transient styles */
    #${OVERLAY_ID},#${OVERLAY_ID} *{box-sizing:border-box}

    /* Alive Design floating cards (offline / toast / update banner) */
    .ms-card-toast{position:fixed!important;left:50%;top:66px;transform:translateX(-50%);
      z-index:2147483647;font:500 13px/1.45 "MiSans","Segoe UI",system-ui,sans-serif;
      display:flex;gap:12px;align-items:center;padding:11px 16px;border-radius:18px;
      background:rgba(26,26,32,.9);backdrop-filter:blur(22px) saturate(160%);-webkit-backdrop-filter:blur(22px) saturate(160%);
      color:#f4f4f6;border:1px solid rgba(255,255,255,.11);
      box-shadow:0 18px 44px -14px rgba(0,0,0,.55),inset 0 1px 0 rgba(255,255,255,.06);
      max-width:min(92vw,560px);box-sizing:border-box;
      animation:msAliveCardIn .45s ${SPRING_BOUNCY} both}
    .ms-card-toast button{border:0;cursor:pointer;font:600 12px/1 "MiSans","Segoe UI",system-ui,sans-serif;
      border-radius:11px;padding:8px 13px;white-space:nowrap;transition:transform .45s ${SPRING_BOUNCY},background-color .2s ease,filter .2s ease}
    .ms-card-toast button:hover{filter:brightness(1.08)}
    .ms-card-toast button:active{transform:scale(.96)}
    #misuite-offline{border-color:rgba(229,72,77,.4)!important;background:rgba(36,22,24,.92)!important}
    #misuite-offline button{background:${ACCENT}!important;color:#fff!important}
    #misuite-toast{background:rgba(34,22,22,.92)!important;border-color:rgba(229,72,77,.35)!important}
    #${UPDATE_BANNER_ID}{border-color:rgba(255,105,0,.45)!important}
    #${UPDATE_BANNER_ID} .ms-up-icon{width:26px;height:26px;border-radius:9px;flex:none;display:inline-flex;
      align-items:center;justify-content:center;background:rgba(255,105,0,.16);color:#ff8533;font-weight:700}
    #${UPDATE_BANNER_ID} .ms-up-text{flex:1;min-width:0}
    #${UPDATE_BANNER_ID} .ms-up-sub{display:block;font-size:11px;color:#a9adb8;margin-top:2px;font-weight:400}
    #${UPDATE_BANNER_ID} .ms-up-go{background:linear-gradient(180deg,#ff7d24,#ff6900)!important;color:#fff!important;
      box-shadow:0 6px 18px -6px rgba(255,105,0,.7)!important}
    #${UPDATE_BANNER_ID} .ms-up-close{background:transparent!important;color:#9c9fa9!important;padding:7px 9px!important}
    #${UPDATE_BANNER_ID} .ms-up-close:hover{color:#fff!important;background:rgba(255,255,255,.08)!important}
    @keyframes msAliveCardIn{
      from{opacity:0;transform:translateX(-50%) translateY(-8px) scale(.96)}
      to{opacity:1;transform:translateX(-50%) translateY(0) scale(1)}
    }

    /* Elastic orange loading bar (Alive Design glow + fluid spring motion) */
    #${PROGRESS_ID}{position:fixed!important;top:0!important;left:0!important;right:0!important;height:14px!important;
      z-index:2147483647!important;pointer-events:none!important;overflow:hidden!important;
      margin:0!important;padding:0!important;background:transparent!important;border:0!important;
      opacity:0!important;transition:opacity .24s cubic-bezier(.4,0,.2,1)!important;will-change:opacity}
    #${PROGRESS_ID}.on{opacity:1!important}
    #${PROGRESS_ID} .ms-bar{position:absolute!important;top:1px!important;left:0!important;width:100%!important;height:4px!important;
      margin:0!important;padding:0!important;border:0!important;border-radius:999px!important;
      transform-origin:0 50%!important;
      background:linear-gradient(90deg,#ff6900 0%,#ff9642 50%,#ffb066 100%)!important;
      box-shadow:0 0 14px rgba(255,105,0,.85),0 0 5px rgba(255,150,60,.95),inset 0 1px 0 rgba(255,255,255,.35)!important;
      will-change:transform;
      transform:translate3d(0%,0,0) scaleX(.12);
      animation:misuite-elastic 1.3s ${SPRING_LIQUID} infinite alternate;
      animation-play-state:paused}
    #${PROGRESS_ID}.running .ms-bar{animation-play-state:running}
    @keyframes misuite-elastic{
      0%{transform:translate3d(0%,0,0) scaleX(.12) scaleY(1)}
      35%{transform:translate3d(24%,0,0) scaleX(.5) scaleY(1.12)}
      70%{transform:translate3d(60%,0,0) scaleX(.26) scaleY(.96)}
      100%{transform:translate3d(86%,0,0) scaleX(.18) scaleY(1)}
    }
    #${VEIL_ID}{position:fixed!important;inset:0!important;z-index:2147483646!important;
      pointer-events:none!important;background:#141417!important;opacity:0;
      transition:opacity .26s cubic-bezier(.22,1,.36,1)!important;will-change:opacity}
    #${VEIL_ID}.in{opacity:.2;transition:none!important}
  `;

  /* Alive Design skin for Mi Cloud pages — visual-only, no geometry changes. */
  const ALIVE_PAGE_CSS = `
    .ms-ap-primary:not([disabled]):not(.disabled) {
      background-color: ${ACCENT} !important;
      background-image: linear-gradient(180deg, #ff7d24 0%, #ff6900 100%) !important;
      border-color: rgba(255, 150, 70, 0.5) !important;
      color: #ffffff !important;
      border-radius: 12px !important;
      box-shadow: 0 6px 18px -8px rgba(255, 105, 0, 0.55) !important;
      transition: background-color .25s ease, border-color .25s ease, box-shadow .35s ease, filter .35s cubic-bezier(.22,1,.36,1), opacity .25s ease !important;
    }
    .ms-ap-primary:hover:not([disabled]):not(.disabled) {
      background-color: #ff7d24 !important;
      border-color: rgba(255, 170, 100, 0.75) !important;
      box-shadow: 0 10px 24px -8px rgba(255, 105, 0, 0.65) !important;
      opacity: 1 !important;
    }
    .ms-ap-primary:active:not([disabled]):not(.disabled) {
      filter: brightness(0.92) !important;
      box-shadow: 0 2px 8px -4px rgba(255, 105, 0, 0.5) !important;
    }
    .ms-ap-primary[disabled], .ms-ap-primary.disabled {
      background: rgba(255, 105, 0, 0.3) !important;
      border-color: transparent !important;
      color: rgba(255, 255, 255, 0.85) !important;
      border-radius: 12px !important;
      box-shadow: none !important;
    }

    .ms-ap-secondary:not([disabled]):not(.disabled) {
      border-radius: 12px !important;
      transition: background-color .25s ease, border-color .25s ease, box-shadow .3s ease, filter .35s cubic-bezier(.22,1,.36,1) !important;
    }
    .ms-ap-secondary:hover:not([disabled]):not(.disabled) {
      border-color: rgba(255, 105, 0, 0.5) !important;
      filter: brightness(1.06) !important;
    }
    .ms-ap-secondary:active:not([disabled]):not(.disabled) {
      filter: brightness(0.95) !important;
    }

    .ms-ap-danger:not([disabled]) {
      border-radius: 12px !important;
      transition: background-color .25s ease, box-shadow .3s ease, filter .35s ease !important;
    }
    .ms-ap-danger:hover:not([disabled]) {
      box-shadow: 0 6px 18px -8px rgba(232, 17, 35, 0.45) !important;
    }

    /* Progress bars inside Mi Cloud (upload, storage, tasks) */
    .miui-progress-inner, .ant-progress-bg, [class*="progress-bar__inner"] {
      background: linear-gradient(90deg, #ff6900, #ff8f3d) !important;
      background-image: linear-gradient(90deg, #ff6900, #ff8f3d) !important;
      border-radius: 999px !important;
      box-shadow: 0 0 8px rgba(255, 105, 0, 0.35) !important;
      transition: width .6s cubic-bezier(.22, 1, .36, 1), transform .6s cubic-bezier(.22, 1, .36, 1) !important;
    }
    .miui-progress, .ant-progress-inner {
      border-radius: 999px !important;
    }

    /* Loading spinners */
    .miuiicon-loading, .anticon-loading {
      color: ${ACCENT} !important;
    }

    /* Softer modal corners to match rounded Alive buttons */
    .miui-modal-content, .ant-modal-content {
      border-radius: 20px !important;
    }
  `;

  function ensureStyle() {
    if (!document.getElementById(STYLE_ID)) {
      const st = document.createElement("style");
      st.id = STYLE_ID;
      st.textContent = CSS;
      (document.head || document.documentElement).appendChild(st);
    }
    if (!document.getElementById(ALIVE_STYLE_ID)) {
      const ap = document.createElement("style");
      ap.id = ALIVE_STYLE_ID;
      ap.textContent = ALIVE_PAGE_CSS;
      (document.head || document.documentElement).appendChild(ap);
    }
  }

  /* ---------- Runtime tagger for Mi Cloud page buttons ---------- */
  // Classifies real text buttons by their computed colors/geometry so icon-only
  // buttons, menus and inline links never get painted as solid orange buttons.
  function parseRgb(str) {
    const m = String(str || "").match(/rgba?\(\s*([\d.]+)[,\s]+([\d.]+)[,\s]+([\d.]+)(?:[,\s/]+([\d.]+))?/i);
    if (!m) return null;
    return { r: +m[1], g: +m[2], b: +m[3], a: m[4] === undefined ? 1 : +m[4] };
  }

  function isBlueAccent(c) {
    return c && c.a > 0.35 && c.b > 140 && c.b > c.r + 45 && c.b >= c.g;
  }
  function isRedAccent(c) {
    return c && c.a > 0.4 && c.r > 170 && c.g < 115 && c.b < 120;
  }

  let tagScheduled = false;
  function scheduleTagAlive() {
    if (tagScheduled) return;
    tagScheduled = true;
    setTimeout(() => {
      tagScheduled = false;
      tagAliveButtons();
    }, 350);
  }

  let toneScheduled = false;
  let lastToneAt = 0;
  function scheduleToneSample(minIntervalMs) {
    if (toneScheduled) return;
    toneScheduled = true;
    const interval = minIntervalMs || 0;
    const run = () => {
      toneScheduled = false;
      lastToneAt = Date.now();
      sampleTone();
    };
    const wait = Math.max(0, interval - (Date.now() - lastToneAt));
    if (wait === 0) requestAnimationFrame(run);
    else setTimeout(() => requestAnimationFrame(run), wait);
  }

  // Bounded catch-up passes after navigation/SPA re-render instead of an
  // everlasting interval scanning the DOM while the user is idle.
  const routeRefreshTimers = [];
  function scheduleRouteRefresh() {
    if (IS_ERROR_PAGE) return;
    for (const t of routeRefreshTimers) clearTimeout(t);
    routeRefreshTimers.length = 0;
    scheduleTagAlive();
    scheduleToneSample(0);
    for (const delay of [900, 2000]) {
      routeRefreshTimers.push(setTimeout(() => {
        if (document.hidden) return;
        tagAliveButtons();
        sampleTone();
      }, delay));
    }
  }

  function tagAliveButtons() {
    if (IS_ERROR_PAGE || document.hidden || !document.body) return;
    const candidates = document.querySelectorAll(
      'button, [role="button"], .ko-button, input[type="button"], input[type="submit"], a'
    );
    let count = 0;
    for (const el of candidates) {
      if (count > 500) break;
      if (el.hasAttribute("data-ms-ap")) continue;
      if (el.closest && (el.closest("#" + OVERLAY_ID) || el.closest("#" + UPDATE_BANNER_ID))) continue;

      const text = (el.innerText || el.textContent || "").trim();
      if (!text || text.length > 80) { el.setAttribute("data-ms-ap", "skip"); continue; }

      const rect = el.getBoundingClientRect();
      if (rect.width < 54 || rect.height < 22 || rect.width > 720) {
        if (rect.width > 0 || rect.height > 0) el.setAttribute("data-ms-ap", "skip");
        continue;
      }

      let cs;
      try { cs = getComputedStyle(el); } catch (e) { continue; }
      if (!cs || cs.visibility === "hidden" || cs.display === "none") continue;

      const cls = String(el.className || "");
      const clsHint = /btn|button/i.test(cls);
      const isNativeBtn = el.tagName === "BUTTON" || el.getAttribute("role") === "button" || el.tagName === "INPUT";
      const bg = parseRgb(cs.backgroundColor);
      const hasBorder = parseFloat(cs.borderTopWidth) > 0;
      const looksLikeButton = isNativeBtn || clsHint || el.classList.contains("ko-button") || (bg && bg.a > 0.08) || hasBorder;

      // Plain inline text links must remain plain links.
      if (el.tagName === "A" && !looksLikeButton) {
        el.setAttribute("data-ms-ap", "skip");
        continue;
      }
      if (!isNativeBtn && !looksLikeButton) continue;

      el.setAttribute("data-ms-ap", "1");
      count++;

      const borderCol = parseRgb(cs.borderTopColor);
      const dangerHint = /danger|delete|remove|warn/i.test(cls) || borderCol && borderCol.r > 190 && borderCol.g < 100 && isRedAccent(borderCol) && borderCol.r - borderCol.g > 90;
      const disabled = el.disabled || el.getAttribute("aria-disabled") === "true" || el.classList.contains("disabled");

      if (!disabled && (isBlueAccent(bg) || (borderCol && isBlueAccent(borderCol) && bg && bg.a > 0.6 && bg.b > 140) || cls.includes("ko-button") || /login-btn-|btn-primary/.test(cls))) {
        if (!isRedAccent(bg) && !dangerHint) {
          el.classList.add("ms-ap-primary");
          continue;
        }
      }
      if (isRedAccent(bg) || dangerHint) {
        el.classList.add("ms-ap-danger");
      } else {
        el.classList.add("ms-ap-secondary");
      }
    }
  }

  /* ---------- Inline style armor (prevents white buttons even if <style> is removed) ---------- */
  // Uses CSSOM setProperty(..., "important") on each element directly. Site stylesheets,
  // React head reconciliation or color-scheme changes can never override inline !important.
  function setImp(el, prop, value) {
    el.style.setProperty(prop, value, "important");
  }

  function applyOverlayArmor(root) {
    if (!root) return;
    const rootProps = {
      "position": "fixed", "top": "0", "left": "0", "right": "0", "height": "60px",
      "z-index": "2147483647", "display": "flex", "align-items": "flex-start",
      "justify-content": "space-between", "padding": "10px 10px 0 10px",
      "box-sizing": "border-box", "pointer-events": "none", "background-color": "transparent",
      "background-image": "none", "user-select": "none"
    };
    for (const k in rootProps) setImp(root, k, rootProps[k]);

    const groups = root.querySelectorAll(".ms-group");
    for (const g of groups) {
      const gp = {
        "display": "flex", "align-items": "center", "gap": "8px", "padding": "0",
        "background-color": "transparent", "background-image": "none",
        "border": "0", "box-shadow": "none", "backdrop-filter": "none",
        "-webkit-backdrop-filter": "none", "pointer-events": "auto"
      };
      for (const k in gp) setImp(g, k, gp[k]);
    }

    const btns = root.querySelectorAll(".ms-btn");
    for (const b of btns) {
      const bp = {
        "appearance": "none", "-webkit-appearance": "none", "position": "relative",
        "background-color": "rgba(36, 36, 44, 0.86)", "background-image": "none",
        "backdrop-filter": "none", "-webkit-backdrop-filter": "none",
        "border": "1px solid rgba(255, 255, 255, 0.17)", "border-radius": "12px",
        "box-shadow": "0 6px 20px -8px rgba(0, 0, 0, 0.28), inset 0 1px 0 rgba(255, 255, 255, 0.18)",
        "color": "#ffffff", "width": "36px", "height": "34px", "margin": "0",
        "display": "inline-flex", "align-items": "center", "justify-content": "center",
        "cursor": "pointer", "padding": "0", "box-sizing": "border-box"
      };
      for (const k in bp) setImp(b, k, bp[k]);
      const icon = b.querySelector("svg");
      if (icon) {
        setImp(icon, "stroke", "#ffffff");
        setImp(icon, "fill", "none");
        setImp(icon, "color", "#ffffff");
        setImp(icon, "width", "17px");
        setImp(icon, "height", "17px");
      }
    }
  }

  /* ---------- Top control bar ---------- */
  function buildOverlay() {
    if (!document.body) return;
    try { document.documentElement.classList.add("misuite-spaced"); } catch (e) { /* noop */ }
    ensureStyle();
    const existing = document.getElementById(OVERLAY_ID);
    if (existing) { applyOverlayArmor(existing); return; }

    const root = document.createElement("div");
    root.id = OVERLAY_ID;
    root.setAttribute("data-tone", "dark");
    root.innerHTML = `
      <div class="ms-drag" data-drag="1"></div>
      <div class="ms-group">
        <button class="ms-btn" data-action="back" title="Voltar" aria-label="Voltar">${ICONS.back}</button>
        <button class="ms-btn" data-action="home" title="Início (us.i.mi.com)" aria-label="Início">${ICONS.home}</button>
      </div>
      <div class="ms-group">
        <button class="ms-btn" data-action="openSettings" title="Configurações" aria-label="Configurações">${ICONS.gear}<span class="ms-update-dot" id="ms-update-dot"></span></button>
        <button class="ms-btn" data-action="minimize" title="Minimizar" aria-label="Minimizar">${ICONS.min}</button>
        <button class="ms-btn ms-close" data-action="close" title="Fechar" aria-label="Fechar">${ICONS.close}</button>
      </div>`;
    // Apply armor BEFORE inserting into the DOM so it never paints unstyled.
    applyOverlayArmor(root);
    document.body.appendChild(root);

    root.addEventListener("click", (e) => {
      const btn = e.target.closest("[data-action]");
      if (!btn) return;
      e.preventDefault();
      e.stopPropagation();
      const action = btn.getAttribute("data-action");
      sendAction(action);
    }, true);

    const beginDrag = (e) => {
      if (e.button !== 0) return;
      e.preventDefault();
      sendAction("drag");
    };
    root.querySelector(".ms-drag").addEventListener("mousedown", beginDrag);
    root.querySelector(".ms-drag").addEventListener("dblclick", (e) => {
      e.preventDefault();
      sendAction("toggleMaximize");
    });

    sampleTone();
  }

  /* ---------- Update ready badge & banner (driven by Rust shell) ---------- */
  let updateReady = false;
  let updateVersion = "";
  let dismissedBannerVersion = "";

  function renderUpdateUi() {
    const dot = document.getElementById("ms-update-dot");
    if (dot) dot.classList.toggle("on", updateReady);

    let banner = document.getElementById(UPDATE_BANNER_ID);
    const shouldShow = updateReady && updateVersion && dismissedBannerVersion !== updateVersion;
    if (!shouldShow) {
      if (banner) banner.remove();
      return;
    }
    if (!document.body) return;
    ensureStyle();
    if (!banner) {
      banner = document.createElement("div");
      banner.id = UPDATE_BANNER_ID;
      banner.className = "ms-card-toast";
      banner.innerHTML = `
        <span class="ms-up-icon" aria-hidden="true">↑</span>
        <span class="ms-up-text"><span class="ms-up-title"></span><span class="ms-up-sub">Baixado e verificado · clique para atualizar</span></span>
        <button type="button" class="ms-up-go">Atualizar</button>
        <button type="button" class="ms-up-close" title="Agora não" aria-label="Agora não">✕</button>`;
      banner.querySelector(".ms-up-go").addEventListener("click", (e) => {
        e.stopPropagation();
        sendAction("openSettings");
      });
      banner.querySelector(".ms-up-close").addEventListener("click", (e) => {
        e.stopPropagation();
        dismissedBannerVersion = updateVersion;
        banner.remove();
      });
      document.body.appendChild(banner);
    }
    banner.querySelector(".ms-up-title").textContent = "Nova versão v" + updateVersion.replace(/\.0$/, "") + " disponível";
  }

  window.__MISUITE_UPDATE_STATE__ = (ready, version) => {
    const changedVersion = (version || "") !== updateVersion;
    updateReady = !!ready;
    updateVersion = version || "";
    if (!updateReady) dismissedBannerVersion = "";
    else if (changedVersion) dismissedBannerVersion = "";
    renderUpdateUi();
  };

  /* ---------- Adaptive icon tone: sample page background under the bar ---------- */
  function parseRgba(rgba) {
    const m = rgba.match(/[\d.]+/g);
    if (!m) return null;
    const [r, g, b, a] = m.map(Number);
    return [r, g, b, a === undefined ? 1 : a];
  }
  const luminance = (r, g, b) => (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255;

  function toneAt(x, y) {
    const els = document.elementsFromPoint(x, y);
    for (const el of els) {
      if (el === document.documentElement || el === document.body) continue;
      if (el.closest && (el.closest("#" + OVERLAY_ID) || el.closest("#" + UPDATE_BANNER_ID))) continue;
      let layers = [];
      let node = el;
      while (node && node !== document.documentElement) {
        const c = parseRgba(getComputedStyle(node).backgroundColor);
        if (c && c[3] > 0) layers.push(c);
        node = node.parentElement;
      }
      if (!layers.length) continue;
      let lum = 0;
      let remaining = 1;
      for (const [r, g, b, a] of layers) {
        lum += luminance(r, g, b) * a * remaining;
        remaining *= 1 - a;
        if (remaining < 0.02) break;
      }
      return lum > 0.5 ? "light" : "dark";
    }
    return null;
  }

  function sampleTone() {
    const root = document.getElementById(OVERLAY_ID);
    if (!root || !document.body) return;
    // toneAt already skips overlay descendants; no need to touch root.style.
    const w = window.innerWidth;
    const points = [
      [28, 30],
      [Math.max(28, w - 28), 30],
      [Math.floor(w / 2), 30],
    ];
    let tone = null;
    for (const [x, y] of points) {
      tone = toneAt(x, y);
      if (tone) break;
    }
    root.setAttribute("data-tone", tone || "dark");
  }

  /* ---------- Elastic orange loading bar (top edge) ---------- */
  let progressShownAt = 0;
  let progressHideTimer = null;
  let progressPauseTimer = null;
  let progressPulseTimer = null;

  function ensureProgress() {
    const root = document.documentElement;
    if (!root) return null;
    ensureStyle();
    let bar = document.getElementById(PROGRESS_ID);
    if (!bar) {
      bar = document.createElement("div");
      bar.id = PROGRESS_ID;
      bar.setAttribute("aria-hidden", "true");
      bar.innerHTML = '<div class="ms-bar"></div>';
      root.appendChild(bar);
    }
    return bar;
  }

  function setProgress(active, immediate) {
    const bar = ensureProgress();
    if (!bar) return;
    if (active) {
      progressShownAt = Date.now();
      clearTimeout(progressHideTimer);
      clearTimeout(progressPauseTimer);
      progressHideTimer = null;
      bar.classList.add("running");
      if (!bar.classList.contains("on")) {
        void bar.offsetWidth;
        bar.classList.add("on");
      }
    } else {
      const wait = immediate ? 0 : Math.max(0, 550 - (Date.now() - progressShownAt));
      clearTimeout(progressHideTimer);
      progressHideTimer = setTimeout(() => {
        progressHideTimer = null;
        const b = document.getElementById(PROGRESS_ID);
        if (!b) return;
        b.classList.remove("on");
        clearTimeout(progressPauseTimer);
        progressPauseTimer = setTimeout(() => {
          const b2 = document.getElementById(PROGRESS_ID);
          if (b2 && !b2.classList.contains("on")) b2.classList.remove("running");
        }, immediate ? 0 : 250);
      }, wait);
    }
  }

  function pulseProgress(ms) {
    clearTimeout(progressPulseTimer);
    setProgress(true);
    progressPulseTimer = setTimeout(() => setProgress(false), ms || 900);
  }
  window.__MISUITE_PROGRESS__ = setProgress;

  let veilTimer = null;
  function revealPage() {
    setProgress(false, true);
    const root = document.documentElement;
    if (!root) return;
    ensureStyle();
    let veil = document.getElementById(VEIL_ID);
    if (!veil) {
      veil = document.createElement("div");
      veil.id = VEIL_ID;
      veil.setAttribute("aria-hidden", "true");
      root.appendChild(veil);
    }
    veil.classList.add("in");
    void veil.offsetWidth;
    requestAnimationFrame(() => {
      veil.classList.remove("in");
    });
    clearTimeout(veilTimer);
    veilTimer = setTimeout(() => {
      const v = document.getElementById(VEIL_ID);
      if (v) v.remove();
    }, 300);
  }
  window.__MISUITE_REVEAL__ = revealPage;

  let readySent = false;
  function hasRenderedContent() {
    if (!document.body) return false;
    for (const el of document.body.children) {
      if (el.id === OVERLAY_ID || el.id === STYLE_ID || el.id === ALIVE_STYLE_ID || el.id === PROGRESS_ID || el.id === VEIL_ID || el.id === UPDATE_BANNER_ID) continue;
      if (el.tagName === "SCRIPT" || el.tagName === "STYLE" || el.tagName === "NOSCRIPT") continue;
      const r = el.getBoundingClientRect();
      if (r.width > 0 || r.height > 0) return true;
    }
    return ((document.body.textContent || "").trim().length > 0);
  }
  function notifyPageReady() {
    if (readySent) return;
    readySent = true;
    try {
      const p = invoke("overlay_action", { action: "pageReady" });
      if (p && typeof p.catch === "function") p.catch(() => {});
    } catch (e) { /* IPC may be unavailable on external domains */ }
  }
  function schedulePageReady() {
    if (readySent) return;
    if (location.protocol !== "http:" && location.protocol !== "https:") return;
    const startedAt = Date.now();
    const check = () => {
      if (readySent) return;
      if (hasRenderedContent() || Date.now() - startedAt > 1200) {
        requestAnimationFrame(() => requestAnimationFrame(notifyPageReady));
      } else {
        setTimeout(check, 80);
      }
    };
    requestAnimationFrame(check);
  }

  // Hook history so SPA route changes also animate the bar. Purely local to
  // history navigation (no wrapping of fetch/XHR, avoiding fingerprint scripts).
  (function hookSpaNavigation() {
    let lastSpaHref = location.href;
    const notify = () => {
      if (location.href === lastSpaHref) return;
      lastSpaHref = location.href;
      pulseProgress(900);
      scheduleRouteRefresh();
    };
    for (const key of ["pushState", "replaceState"]) {
      const orig = history[key];
      if (typeof orig !== "function") continue;
      try {
        history[key] = function (...args) {
          const res = orig.apply(this, args);
          try { notify(); } catch (e) { /* noop */ }
          return res;
        };
      } catch (e) { /* history may be frozen by the site */ }
    }
    window.addEventListener("popstate", notify);
    window.addEventListener("hashchange", notify);
  })();

  (function startProgressOnLoad() {
    ensureProgress();
    if (document.readyState === "complete") {
      schedulePageReady();
      return;
    }
    setProgress(true);
    window.addEventListener("load", () => {
      setProgress(false);
      schedulePageReady();
    }, { once: true });
    document.addEventListener("DOMContentLoaded", () => {
      if (document.readyState !== "complete" && !document.getElementById(PROGRESS_ID)) {
        ensureProgress();
      }
      if (document.readyState !== "complete" && !progressHideTimer) setProgress(true);
    }, { once: true });
  })();

  /* ---------- Auto-login on the Mi Cloud landing page ---------- */
  let autoLoginUntil = 0;
  let autoLoginDone = false;
  let autoLoginTimer = null;
  let autoLoginObserver = null;
  const AUTO_LOGIN_KEY = "misuite-autologin-at";
  const AUTO_LOGIN_SELECTOR = "button.miui-btn.miui-btn-primary.miui-darkmode-support.login-btn-hdPJi";
  function autoLoginRecent() {
    try {
      const at = Number(sessionStorage.getItem(AUTO_LOGIN_KEY) || 0);
      return at > 0 && Date.now() - at < 120000;
    } catch (e) { return false; }
  }
  function markAutoLogin() {
    try { sessionStorage.setItem(AUTO_LOGIN_KEY, String(Date.now())); } catch (e) { /* noop */ }
  }
  function stopAutoLoginWatch() {
    if (autoLoginTimer) {
      clearInterval(autoLoginTimer);
      autoLoginTimer = null;
    }
    if (autoLoginObserver) {
      try { autoLoginObserver.disconnect(); } catch (e) { /* noop */ }
      autoLoginObserver = null;
    }
  }
  function findAutoLoginButton() {
    const btn = document.querySelector(AUTO_LOGIN_SELECTOR);
    if (!btn || btn.disabled) return null;
    const span = btn.querySelector("span");
    const label = ((span ? span.textContent : btn.textContent) || "")
      .normalize("NFD")
      .replace(/[\u0300-\u036f]/g, "")
      .replace(/\s+/g, " ")
      .trim()
      .toLowerCase();
    if (!label.includes("faca o login com a conta xiaomi")) return null;
    const r = btn.getBoundingClientRect();
    if (r.width <= 0 || r.height <= 0) return null;
    return btn;
  }
  function tryAutoLogin() {
    if (autoLoginDone || autoLoginRecent()) {
      stopAutoLoginWatch();
      return true;
    }
    const host = location.hostname;
    if (host !== "us.i.mi.com" && host !== "i.mi.com") return true;
    if ((location.pathname !== "/" && location.pathname !== "") || location.hash) return true;
    const btn = findAutoLoginButton();
    if (!btn) return false;
    autoLoginDone = true;
    autoLoginUntil = Date.now() + 3000;
    markAutoLogin();
    stopAutoLoginWatch();
    btn.click();
    return true;
  }
  function startAutoLoginWatch() {
    if (autoLoginDone || autoLoginRecent()) return;
    const host = location.hostname;
    if (host !== "us.i.mi.com" && host !== "i.mi.com") return;
    if ((location.pathname !== "/" && location.pathname !== "") || location.hash) return;
    if (tryAutoLogin()) return;
    const deadline = Date.now() + 15000;
    const check = () => {
      if (autoLoginDone || Date.now() > deadline) {
        stopAutoLoginWatch();
        return;
      }
      if (!document.hidden) {
        tryAutoLogin();
      }
    };
    autoLoginTimer = setInterval(check, 250);
    try {
      autoLoginObserver = new MutationObserver(check);
      autoLoginObserver.observe(document.documentElement || document, {
        childList: true,
        subtree: true,
        attributes: true,
        attributeFilter: ["class", "disabled", "style"],
      });
    } catch (e) { /* noop */ }
  }
  if (document.readyState === "complete") startAutoLoginWatch();
  else window.addEventListener("load", startAutoLoginWatch, { once: true });

  /* ---------- Route link clicks through the page stack ---------- */
  window.addEventListener("click", (e) => {
    if (Date.now() < autoLoginUntil) return;
    if (e.defaultPrevented || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
    const t = e.target;
    if (!t || !t.closest) return;
    if (t.closest("#" + OVERLAY_ID) || t.closest("#" + UPDATE_BANNER_ID)) return;
    const a = t.closest("a[href]");
    if (!a || a.hasAttribute("download")) return;
    const raw = a.getAttribute("href");
    if (!raw || raw.startsWith("#")) return;
    let next;
    try { next = new URL(a.href, location.href); } catch (err) { return; }
    if (next.protocol !== "http:" && next.protocol !== "https:") return;
    if (next.href === location.href) return;
    if (next.origin === location.origin && next.pathname === location.pathname && next.search === location.search) {
      return;
    }
    e.preventDefault();
    setProgress(true);
    sendAction("navigate", { url: next.href });
  }, false);

  /* ---------- Small error toast (diagnostics) ---------- */
  let toastTimer = null;
  function showToast(msg) {
    if (!document.body) return;
    ensureStyle();
    let toast = document.getElementById("misuite-toast");
    if (!toast) {
      toast = document.createElement("div");
      toast.id = "misuite-toast";
      toast.className = "ms-card-toast";
      document.body.appendChild(toast);
    }
    toast.textContent = msg;
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => toast.remove(), 5000);
  }

  /* ---------- Offline banner ---------- */
  function showOffline() {
    if (IS_ERROR_PAGE || document.getElementById("misuite-offline") || !document.body) return;
    ensureStyle();
    const bar = document.createElement("div");
    bar.id = "misuite-offline";
    bar.className = "ms-card-toast";
    bar.innerHTML = `<span>Sem conexão com o Mi Cloud</span><button type="button">Tentar de novo</button>`;
    bar.querySelector("button").onclick = () => location.reload();
    document.body.appendChild(bar);
  }
  function hideOffline() {
    const bar = document.getElementById("misuite-offline");
    if (bar) bar.remove();
  }
  async function checkOnline() {
    if (IS_ERROR_PAGE) return;
    if (!navigator.onLine) { showOffline(); return; }
    try {
      await fetch(HOME_URL, { method: "HEAD", mode: "no-cors", cache: "no-store" });
      hideOffline();
    } catch (e) {
      showOffline();
    }
  }
  window.addEventListener("online", checkOnline);
  window.addEventListener("offline", showOffline);

  /* ---------- Boot + persistence against SPA re-renders ---------- */
  function ensure() {
    ensureStyle();
    buildOverlay();
    const root = document.getElementById(OVERLAY_ID);
    if (root) sampleTone();
    renderUpdateUi();
    scheduleRouteRefresh();
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", ensure, { once: true });
  } else {
    ensure();
  }

  // Single lightweight observer watching direct children of html/body/head only
  // (no subtree: true) so heavy React lists never trigger our callbacks.
  let observedHead = document.head;
  const observer = new MutationObserver(() => {
    if (document.head && document.head !== observedHead) {
      try {
        observedHead = document.head;
        observer.observe(observedHead, { childList: true, subtree: false });
      } catch (e) { /* noop */ }
    }
    if (!document.getElementById(STYLE_ID) || !document.getElementById(ALIVE_STYLE_ID)) {
      ensureStyle();
    }
    if (!document.getElementById(OVERLAY_ID)) {
      ensure();
    } else {
      applyOverlayArmor(document.getElementById(OVERLAY_ID));
    }
  });
  try {
    observer.observe(document.documentElement, { childList: true, subtree: false });
    if (document.body) observer.observe(document.body, { childList: true, subtree: false });
    if (observedHead) observer.observe(observedHead, { childList: true, subtree: false });
  } catch (e) { /* noop */ }

  // One-time sync with Rust to restore badge/banner if an update was already downloaded.
  setTimeout(() => { sendAction("syncUpdateBadge"); }, 1200);

  // Event-driven updates only: icon tone adapts on scroll/resize and buttons are
  // tagged on user scrolling into new content, never on a fixed polling timer.
  let lastScrollToneAt = 0;
  let lastScrollTagAt = 0;
  window.addEventListener("scroll", () => {
    if (document.hidden) return;
    const now = Date.now();
    if (now - lastScrollToneAt >= 120) {
      lastScrollToneAt = now;
      scheduleToneSample(120);
    }
    if (now - lastScrollTagAt >= 800) {
      lastScrollTagAt = now;
      tagAliveButtons();
    }
  }, { passive: true });
  window.addEventListener("resize", () => {
    if (document.hidden) return;
    scheduleToneSample(100);
  }, { passive: true });
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden) ensure();
  });

  setTimeout(checkOnline, 2500);
})();
