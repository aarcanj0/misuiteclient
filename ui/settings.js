// Mi Suite settings page (local window, Tauri IPC via core invoke).
(() => {
  "use strict";
  const invoke = (cmd, args) => window.__TAURI__.core.invoke(cmd, args || {});
  const $ = (sel) => document.querySelector(sel);

  const state = { autostart: false, close_to_tray: true };
  let saveTimer = null;

  const statusEl = $("#status");
  function setStatus(msg, sticky) {
    statusEl.textContent = msg || "";
    if (msg && !sticky) {
      clearTimeout(setStatus._t);
      setStatus._t = setTimeout(() => (statusEl.textContent = ""), 2600);
    }
  }

  function reflect() {
    $("#opt-autostart").checked = !!state.autostart;
    $("#opt-close-tray").checked = !!state.close_to_tray;
  }

  async function saveNow() {
    try {
      const saved = await invoke("save_settings", { settings: { ...state } });
      Object.assign(state, saved);
      reflect();
      setStatus("Salvo.");
    } catch (err) {
      console.error(err);
      setStatus("Erro ao salvar: " + err, true);
    }
  }

  function saveDebounced() {
    clearTimeout(saveTimer);
    saveTimer = setTimeout(saveNow, 180);
  }

  async function load() {
    reflect(); // instant paint with defaults
    try {
      const saved = await invoke("get_settings");
      Object.assign(state, saved);
      reflect();
    } catch (err) {
      console.warn("get_settings failed, using defaults:", err);
    }
  }

  /* Behaviour toggles */
  $("#opt-autostart").addEventListener("change", (e) => {
    state.autostart = e.target.checked;
    saveDebounced();
  });
  $("#opt-close-tray").addEventListener("change", (e) => {
    state.close_to_tray = e.target.checked;
    saveDebounced();
  });

  /* Window controls (frameless settings window) */
  const LABEL = "settings";
  const winAction = (action) => invoke("window_action", { label: LABEL, action }).catch(() => {});
  $("#btn-min").addEventListener("click", () => winAction("minimize"));
  $("#btn-close").addEventListener("click", () => winAction("close"));
  document.querySelector(".titlebar").addEventListener("mousedown", (e) => {
    if (e.button !== 0 || e.target.closest("button")) return;
    winAction("drag");
  });

  /* Confirmation modal */
  const modal = $("#modal");
  const modalOk = $("#modal-ok");
  let modalResolve = null;
  function confirmDialog(title, text, confirmLabel, danger) {
    $("#modal-title").textContent = title;
    $("#modal-text").textContent = text;
    modalOk.textContent = confirmLabel || "Confirmar";
    modalOk.classList.toggle("btn-danger", danger !== false);
    modalOk.classList.toggle("btn-primary", danger === false);
    modal.classList.remove("hidden");
    // Restart entrance spring animation cleanly.
    const card = modal.querySelector(".modal-card");
    card.style.animation = "none";
    void card.offsetWidth;
    card.style.animation = "";
    return new Promise((resolve) => (modalResolve = resolve));
  }
  function closeModal(result) {
    modal.classList.add("hidden");
    if (modalResolve) modalResolve(result);
    modalResolve = null;
  }
  modalOk.addEventListener("click", () => closeModal(true));
  $("#modal-cancel").addEventListener("click", () => closeModal(false));
  modal.addEventListener("mousedown", (e) => { if (e.target === modal) closeModal(false); });
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && !modal.classList.contains("hidden")) closeModal(false);
  });

  /* Updater UI — mandatory 2h background checks + manual check + download bar */
  const cleanVer = (v) => String(v || "").replace(/\.0$/, "");
  function formatBytes(bytes) {
    if (!bytes || bytes <= 0) return "";
    const mb = bytes / (1024 * 1024);
    return mb >= 1 ? mb.toFixed(1).replace(".", ",") + " MB" : Math.round(bytes / 1024) + " KB";
  }

  let lastReadyVer = null;
  // Starts hidden on every settings window load; persists once downloaded until window closes.
  let manualActive = false;
  let manualStartTime = 0;

  function renderUpdateStatus(st) {
    if (!st) return;
    $("#footer-ver").textContent = "v" + cleanVer(st.current_version);
    $("#current-ver").textContent = "v" + cleanVer(st.current_version);

    const phase = st.phase;
    const hasReady = !!st.ready_version;
    const busy = phase === "checking" || phase === "downloading" || phase === "installing";

    if (phase === "checking" || phase === "downloading") {
      manualActive = true;
      manualStartTime = Date.now();
    } else if (!busy && !hasReady && phase !== "error") {
      // Check finished without downloading anything: hide bar again (with startup grace).
      if (Date.now() - manualStartTime > 1500) manualActive = false;
    }

    const checkBtn = $("#btn-check-update");
    const checkLabel = $("#btn-check-label");
    const refreshIcon = checkBtn.querySelector(".refresh-icon");
    checkBtn.disabled = busy;
    refreshIcon.classList.toggle("spinning", phase === "checking");
    if (phase === "checking") checkLabel.textContent = "Verificando…";
    else if (phase === "downloading") checkLabel.textContent = "Baixando…";
    else if (phase === "installing") checkLabel.textContent = "Instalando…";
    else checkLabel.textContent = "Verificar atualizações";

    const installBtn = $("#btn-install-update");
    const installLabel = $("#btn-install-label");
    installBtn.classList.toggle("hidden", !st.ready_version);
    if (st.ready_version) {
      installLabel.textContent = "Atualizar para v" + cleanVer(st.ready_version);
      installBtn.disabled = phase === "installing";
      if (lastReadyVer !== st.ready_version) {
        lastReadyVer = st.ready_version;
        // Replay entrance spring when a new version becomes ready.
        installBtn.style.animation = "none";
        void installBtn.offsetWidth;
        installBtn.style.animation = "";
      }
    }

    // Progress label + bar below the buttons: visible only when checking, downloading or downloaded.
    const wrap = $("#download-progress-wrap");
    const showBar = hasReady || busy || manualActive;
    wrap.classList.toggle("hidden", !showBar);

    if (showBar) {
      const track = $("#update-progress-track");
      const fill = $("#update-progress-fill");
      const barLabel = $("#update-bar-label");
      const barPct = $("#update-bar-pct");
      track.classList.remove("indeterminate", "is-error");

      if (phase === "checking" || (manualActive && phase === "idle" && !hasReady)) {
        track.classList.add("indeterminate");
        barLabel.textContent = "Buscando Atualizações";
        barPct.textContent = "";
      } else if (phase === "downloading") {
        const pct = st.progress_percent || 0;
        fill.style.transform = "scaleX(" + (pct / 100).toFixed(4) + ")";
        barLabel.textContent = st.total_bytes > 0
          ? "Baixando (" + formatBytes(st.downloaded_bytes) + " / " + formatBytes(st.total_bytes) + ")"
          : "Baixando…";
        barPct.textContent = pct + "%";
      } else if (phase === "installing") {
        fill.style.transform = "scaleX(1)";
        barLabel.textContent = "Instalando atualização";
        barPct.textContent = "100%";
      } else if (hasReady) {
        fill.style.transform = "scaleX(1)";
        barLabel.textContent = "Download concluído";
        barPct.textContent = "100%";
      } else if (phase === "error") {
        track.classList.add("is-error");
        barLabel.textContent = "Buscando Atualizações";
        barPct.textContent = "";
      }
    }

    const msg = $("#update-msg");
    msg.classList.remove("is-ready", "is-error", "is-ok");
    if (st.just_updated && phase !== "installing") {
      msg.textContent = "Atualizado com sucesso para a versão v" + cleanVer(st.just_updated) + "!";
      msg.classList.add("is-ok");
    } else if (phase === "checking" || phase === "downloading" || phase === "installing") {
      // Bar label + percentage already communicate what is happening.
      msg.textContent = "";
    } else {
      msg.textContent = st.message || "";
      if (phase === "error") msg.classList.add("is-error");
      else if (st.ready_version) msg.classList.add("is-ready");
    }
    msg.classList.toggle("hidden", !msg.textContent);

    // Hide the whole block cleanly when neither bar nor message is shown.
    $("#download-block").classList.toggle("hidden", !showBar && !msg.textContent);
  }

  let pollInFlight = false;
  async function pollUpdateStatus() {
    if (pollInFlight) return;
    pollInFlight = true;
    try {
      const st = await invoke("get_update_status");
      renderUpdateStatus(st);
    } catch (err) {
      console.warn("get_update_status failed:", err);
    } finally {
      pollInFlight = false;
    }
  }

  $("#btn-check-update").addEventListener("click", async () => {
    const btn = $("#btn-check-update");
    manualActive = true;
    manualStartTime = Date.now();
    btn.disabled = true;
    $("#download-block").classList.remove("hidden");
    $("#download-progress-wrap").classList.remove("hidden");
    $("#update-bar-label").textContent = "Buscando Atualizações";
    $("#update-bar-pct").textContent = "";
    const track = $("#update-progress-track");
    track.classList.remove("is-error", "indeterminate");
    void track.offsetWidth;
    track.classList.add("indeterminate");
    try {
      await invoke("check_updates_now");
    } catch (err) {
      console.error(err);
    }
    setTimeout(pollUpdateStatus, 150);
    setTimeout(pollUpdateStatus, 600);
  });

  $("#btn-install-update").addEventListener("click", async () => {
    const ver = cleanVer(lastReadyVer || "");
    const ok = await confirmDialog(
      "Atualizar para a versão " + ver + "?",
      "O Mi Suite será fechado, o Windows pedirá permissão de administrador (UAC) e a instalação rodará automaticamente. Ao terminar, o app reabre sozinho. Seu login do Mi Cloud e suas configurações são mantidos.",
      "Atualizar agora",
      false
    );
    if (!ok) return;
    const btn = $("#btn-install-update");
    btn.disabled = true;
    try {
      await invoke("install_update");
    } catch (err) {
      console.error(err);
      setStatus("Erro ao instalar: " + err, true);
      btn.disabled = false;
      pollUpdateStatus();
    }
  });

  // Opened from tray item ("Verificar atualizações" / "Atualizar para vX…").
  window.__MISUITE_OPEN_UPDATES__ = () => {
    const sec = $("#sec-updates");
    const card = $("#update-card");
    if (sec) sec.scrollIntoView({ behavior: "smooth", block: "start" });
    if (card) {
      card.classList.remove("flash");
      void card.offsetWidth;
      card.classList.add("flash");
    }
    pollUpdateStatus();
  };

  setInterval(pollUpdateStatus, 800);

  /* Data actions */
  $("#btn-clear-nav").addEventListener("click", async (e) => {
    const btn = e.currentTarget;
    const ok = await confirmDialog(
      "Limpar dados de navegação",
      "Cache, cookies e dados do site serão apagados. Você será desconectado do Mi Cloud; as configurações do app serão mantidas.",
      "Limpar",
      true
    );
    if (!ok) return;
    btn.disabled = true;
    setStatus("Limpando…");
    try {
      await invoke("clear_browsing_data");
      setStatus("Dados de navegação limpos.");
    } catch (err) {
      setStatus("Erro ao limpar: " + err, true);
    } finally {
      btn.disabled = false;
    }
  });

  $("#btn-clear-app").addEventListener("click", async (e) => {
    const btn = e.currentTarget;
    const ok = await confirmDialog(
      "Redefinir o app",
      "Todos os dados do app serão apagados (login, cache e configurações) e o Mi Suite será reaberto limpo. Continuar?",
      "Redefinir",
      true
    );
    if (!ok) return;
    btn.disabled = true;
    setStatus("Redefinindo…");
    try {
      await invoke("clear_app_data");
    } catch (err) {
      setStatus("Erro ao redefinir: " + err, true);
      btn.disabled = false;
    }
  });

  load();
  pollUpdateStatus();
})();
