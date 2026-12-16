(function () {
  async function invoke(cmd, argsJson) {
    try {
      if (!window.__TAURI_INTERNALS__ || !window.__TAURI_INTERNALS__.invoke) {
        return {
          ok: false,
          error: "The desktop bridge is not available. Open Nitrogen in its app window (or run it with Tauri).",
        };
      }
      let args = {};
      if (typeof argsJson === "string" && argsJson.length > 0) {
        args = JSON.parse(argsJson);
      } else if (argsJson && typeof argsJson === "object") {
        args = argsJson;
      }
      const value = await window.__TAURI_INTERNALS__.invoke(cmd, args);
      return { ok: true, value: value === undefined ? null : value };
    } catch (e) {
      const message = typeof e === "string" ? e : e && e.message ? e.message : String(e);
      return { ok: false, error: message };
    }
  }

  async function copyText(text) {
    try {
      if (navigator.clipboard && navigator.clipboard.writeText) {
        await navigator.clipboard.writeText(text);
        return true;
      }
    } catch (_) {
      // fall through to the selection copy below
    }
    try {
      const area = document.createElement("textarea");
      area.value = text;
      area.setAttribute("readonly", "");
      area.style.position = "fixed";
      area.style.top = "-1000px";
      area.style.opacity = "0";
      document.body.appendChild(area);
      area.select();
      const ok = document.execCommand("copy");
      area.remove();
      return ok;
    } catch (_) {
      return false;
    }
  }

  function setTheme(mode) {
    const clean = mode === "light" || mode === "dark" ? mode : "system";
    document.documentElement.setAttribute("data-theme", clean);
  }

  function focusById(id) {
    const el = document.getElementById(id);
    if (el && el.focus) {
      el.focus();
      if (typeof el.select === "function" && el.tagName !== "TEXTAREA") {
        try {
          el.select();
        } catch (_) {}
      }
    }
  }

  function blurActive() {
    if (document.activeElement && document.activeElement.blur) {
      document.activeElement.blur();
    }
  }

  function nowMs() {
    return performance.now();
  }

  function sleep(ms) {
    return new Promise(function (resolve) {
      setTimeout(resolve, ms);
    });
  }

  function scrollToBottom(id) {
    const el = document.getElementById(id);
    if (el) {
      el.scrollTop = el.scrollHeight;
    }
  }

  function isNearBottom(id) {
    const el = document.getElementById(id);
    if (!el) {
      return true;
    }
    return el.scrollHeight - el.scrollTop - el.clientHeight < 140;
  }

  function scrollIntoView(id) {
    const el = document.getElementById(id);
    if (el && el.scrollIntoView) {
      el.scrollIntoView({ block: "nearest" });
    }
  }

  function isMac() {
    const platform = navigator.platform || navigator.userAgent || "";
    return /Mac|iPhone|iPad/.test(platform);
  }

  window.nitrogen = {
    invoke: invoke,
    copyText: copyText,
    setTheme: setTheme,
    focusById: focusById,
    blurActive: blurActive,
    nowMs: nowMs,
    sleep: sleep,
    scrollToBottom: scrollToBottom,
    isNearBottom: isNearBottom,
    scrollIntoView: scrollIntoView,
    isMac: isMac,
  };
})();
