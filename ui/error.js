// Mi Suite — Custom connection error page (offline vs. other network errors).
(() => {
  "use strict";

  const HOME_FALLBACK = "https://us.i.mi.com/";
  const params = new URLSearchParams(window.location.search);
  const kind = params.get("kind") === "offline" ? "offline" : "error";
  const code = Number(params.get("code") || 0);

  let targetUrl = "";
  try {
    const raw = params.get("url") || "";
    const u = new URL(raw);
    if (u.protocol === "http:" || u.protocol === "https:") targetUrl = u.href;
  } catch (e) { /* invalid or missing url */ }

  // Map WebView2 COREWEBVIEW2_WEB_ERROR_STATUS codes to friendly copy.
  function describeError(c) {
    switch (c) {
      case 7: // TIMEOUT
        return "O servidor demorou muito para responder. Verifique sua conexão ou tente novamente em instantes.";
      case 13: // HOST_NAME_NOT_RESOLVED
        return "Não foi possível encontrar o endereço do servidor (falha de DNS). Confira o Wi-Fi ou a rede e tente de novo.";
      case 12: // CANNOT_CONNECT
        return "Não foi possível conectar ao servidor. A conexão foi recusada ou está bloqueada.";
      case 9: // CONNECTION_ABORTED
        return "A conexão com o servidor foi interrompida antes de a página terminar de carregar.";
      case 10: // CONNECTION_RESET
        return "A conexão com o servidor foi redefinida inesperadamente. Tente novamente.";
      case 6: // SERVER_UNREACHABLE
        return "O servidor está inacessível no momento. Tente novamente mais tarde.";
      case 8: // ERROR_HTTP_INVALID_SERVER_RESPONSE
        return "O servidor enviou uma resposta inválida. Tente novamente.";
      case 1: // CERTIFICATE_COMMON_NAME_IS_INCORRECT
      case 2: // CERTIFICATE_EXPIRED
      case 3: // CLIENT_CERTIFICATE_CONTAINS_ERRORS
      case 4: // CERTIFICATE_REVOKED
      case 5: // CERTIFICATE_IS_INVALID
        return "Há um problema com o certificado de segurança (HTTPS) deste site.";
      case 15: // REDIRECT_FAILED
        return "Não foi possível concluir o redirecionamento para esta página.";
      case 17: // VALID_AUTHENTICATION_CREDENTIALS_REQUIRED
        return "Este endereço exige autenticação para carregar a página.";
      case 18: // VALID_PROXY_AUTHENTICATION_REQUIRED
        return "O proxy da sua rede exige autenticação. Faça o login no proxy e tente novamente.";
      default:
        return "Ocorreu um erro de conexão ao carregar a página. Verifique sua internet e tente novamente.";
    }
  }

  // Technical browser error identifier (Chromium net::ERR_* naming) for the
  // WebView2 COREWEBVIEW2_WEB_ERROR_STATUS code received from the Rust shell.
  function browserErrorCode(c) {
    switch (c) {
      case 1: return "ERR_CERT_COMMON_NAME_INVALID";
      case 2: return "ERR_CERT_DATE_INVALID";
      case 3: return "ERR_BAD_SSL_CLIENT_AUTH_CERT";
      case 4: return "ERR_CERT_REVOKED";
      case 5: return "ERR_CERT_AUTHORITY_INVALID";
      case 6: return "ERR_ADDRESS_UNREACHABLE";
      case 7: return "ERR_CONNECTION_TIMED_OUT";
      case 8: return "ERR_INVALID_HTTP_RESPONSE";
      case 9: return "ERR_CONNECTION_ABORTED";
      case 10: return "ERR_CONNECTION_RESET";
      case 11: return "ERR_INTERNET_DISCONNECTED";
      case 12: return "ERR_CONNECTION_REFUSED";
      case 13: return "ERR_NAME_NOT_RESOLVED";
      case 14: return "ERR_ABORTED";
      case 15: return "ERR_INVALID_REDIRECT";
      case 16: return "ERR_UNEXPECTED";
      default: return "ERR_FAILED";
    }
  }

  const card = document.getElementById("error-card");
  const icon = document.getElementById("error-icon");
  const titleEl = document.getElementById("error-title");
  const descEl = document.getElementById("error-desc");
  const codeEl = document.getElementById("error-code");
  const statusEl = document.getElementById("error-status");
  const retryBtn = document.getElementById("btn-retry");
  const homeBtn = document.getElementById("btn-home");

  card.classList.remove("card-offline", "card-error");
  card.classList.add(kind === "offline" ? "card-offline" : "card-error");

  if (kind === "offline") {
    icon.src = "wi-fi_off_128px.png";
    titleEl.textContent = "Sem internet";
    descEl.textContent = "Você está sem conexão com a internet. Verifique seu Wi-Fi ou a conexão de rede e tente novamente.";
  } else {
    icon.src = "error_128px.png";
    titleEl.textContent = "Não foi possível carregar a página";
    descEl.textContent = describeError(code);
  }

  codeEl.textContent = browserErrorCode(code);

  let retrying = false;
  retryBtn.addEventListener("click", () => {
    if (retrying) return;
    retrying = true;
    retryBtn.disabled = true;
    statusEl.textContent = "Tentando conectar…";
    // Replace the error page in session history so "Back" never lands on it.
    window.location.replace(targetUrl || HOME_FALLBACK);
    setTimeout(() => {
      retrying = false;
      retryBtn.disabled = false;
      statusEl.textContent = "";
    }, 4000);
  });

  homeBtn.addEventListener("click", () => {
    statusEl.textContent = "Abrindo página inicial…";
    const fallback = () => window.location.replace(HOME_FALLBACK);
    try {
      const invoke =
        (window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke) ||
        (window.__TAURI__ && window.__TAURI__.core && window.__TAURI__.core.invoke);
      if (!invoke) {
        fallback();
        return;
      }
      const p = invoke("overlay_action", { action: "home" });
      if (p && typeof p.catch === "function") p.catch(fallback);
    } catch (e) {
      fallback();
    }
  });
})();
