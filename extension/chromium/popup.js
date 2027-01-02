const api = typeof chrome !== "undefined" ? chrome : browser;

let currentSettings = null;
let activeTabId = null;
let saveCounter = 0;

function setBadge(text, cls) {
  const el = document.getElementById("conn-badge");
  el.textContent = text;
  el.className = `badge ${cls || ""}`;
}

function renderGlossAmountControls() {
  if (!currentSettings) return;
  const mode = currentSettings.gloss_count_mode || "fixed_count";
  const modeSel = document.getElementById("gloss-mode");
  const label = document.getElementById("gloss-amount-label");
  const valEl = document.getElementById("gloss-amount-val");
  const slider = document.getElementById("gloss-amount-slider");

  modeSel.value = mode;
  if (mode === "percentage") {
    const pct = Math.max(5, Math.min(100, currentSettings.gloss_percentage || 20));
    label.textContent = "Percentage of phrase";
    slider.min = "5";
    slider.max = "100";
    slider.step = "5";
    slider.value = String(pct);
    valEl.textContent = `${pct}%`;
  } else {
    const cnt = Math.max(1, Math.min(10, currentSettings.gloss_words_per_sentence || 1));
    label.textContent = "Words per sentence";
    slider.min = "1";
    slider.max = "10";
    slider.step = "1";
    slider.value = String(cnt);
    valEl.textContent = cnt === 1 ? "1 word" : `${cnt} words`;
  }
}

function renderSettings() {
  if (!currentSettings) return;
  document.getElementById("toggle-enabled").checked = !!currentSettings.enabled;
  document.getElementById("toggle-context-ai").checked =
    currentSettings.contextual_ai_translation !== false;
  document.getElementById("toggle-content").checked = !!currentSettings.prefer_content_words;
  document.getElementById("toggle-hover").checked = !!currentSettings.show_full_sentence_on_hover;

  const h = Math.max(0, Math.min(85, currentSettings.bottom_offset_pct ?? 9));
  document.getElementById("height-slider").value = String(h);
  document.getElementById("height-val").textContent = `${h}%`;
  renderGlossAmountControls();
}

function updateOffsetDisplay(localOffsetMs) {
  const base = currentSettings ? currentSettings.timing_offset_ms || 0 : 0;
  const total = base + (localOffsetMs || 0);
  document.getElementById("offset-val").textContent = `${total >= 0 ? "+" : ""}${total} ms`;
}

function loadState() {
  api.tabs.query({ active: true, currentWindow: true }, (tabs) => {
    const tab = Array.isArray(tabs) ? tabs[0] : null;
    activeTabId = tab && typeof tab.id === "number" ? tab.id : null;

    api.runtime.sendMessage({ type: "DG_GET_STATUS", tabId: activeTabId }, (res) => {
      if (api.runtime.lastError || !res || !res.ok || !res.data) {
        setBadge("Service Offline", "err");
        document.getElementById("video-status").textContent =
          (res && res.error) || "Cannot reach Desktop Guardian service";
        // Controls can't be saved until settings are loaded: keep trying while open.
        setTimeout(loadState, 2000);
        return;
      }

      setBadge("Connected", "ok");
      currentSettings = res.data.settings;
      renderSettings();
      updateOffsetDisplay(0);
      // Without the dictionary and the AI model most words simply have no translation.
      document.getElementById("dict-warning").hidden =
        !!res.data.lexicon_loaded || !!res.data.opus_mt_available;

      if (activeTabId !== null && tab && tab.url && tab.url.includes("youtube.com")) {
        api.tabs.sendMessage(activeTabId, { type: "DG_QUERY_TAB_STATE" }, (tabRes) => {
          if (api.runtime.lastError || !tabRes || !tabRes.ok) return;
          document.getElementById("video-status").textContent =
            tabRes.statusLabel || "Watching YouTube";
          document.getElementById("track-info").textContent = tabRes.trackLabel
            ? `Track: ${tabRes.trackLabel} (${tabRes.sentenceCount || 0} sentences) • Click any word to translate`
            : "Click any word in the subtitle to translate it in context.";
          updateOffsetDisplay(tabRes.localOffsetMs || 0);
        });
      } else {
        document.getElementById("video-status").textContent = "Open a YouTube watch page";
        document.getElementById("track-info").textContent = res.data.lexicon_loaded
          ? `Offline lexicon (${res.data.lexicon_lemmas.toLocaleString()} lemmas) + Opus-MT context AI`
          : "Using embedded core lexicon";
      }
    });
  });
}

function saveSettingsPatch(patch) {
  if (!currentSettings) {
    setBadge("Not saved", "err");
    return;
  }
  const next = { ...currentSettings, ...patch };
  currentSettings = next;
  const saveId = ++saveCounter;
  api.runtime.sendMessage({ type: "DG_UPDATE_SETTINGS", settings: next }, (res) => {
    const failed = api.runtime.lastError || !res || !res.ok || !res.data || !res.data.settings;
    // A newer change is already on its way: its reply decides what is shown.
    if (saveId !== saveCounter) return;
    if (failed) {
      setBadge("Not saved", "err");
      document.getElementById("video-status").textContent =
        (res && res.error) || "Settings could not be saved";
      loadState();
      return;
    }
    setBadge("Connected", "ok");
    currentSettings = res.data.settings;
    renderSettings();
  });
}

document.getElementById("toggle-enabled").addEventListener("change", (ev) => {
  saveSettingsPatch({ enabled: !!ev.target.checked });
});
document.getElementById("toggle-context-ai").addEventListener("change", (ev) => {
  saveSettingsPatch({ contextual_ai_translation: !!ev.target.checked });
});
document.getElementById("toggle-content").addEventListener("change", (ev) => {
  saveSettingsPatch({ prefer_content_words: !!ev.target.checked });
});
document.getElementById("toggle-hover").addEventListener("change", (ev) => {
  saveSettingsPatch({ show_full_sentence_on_hover: !!ev.target.checked });
});

document.getElementById("gloss-mode").addEventListener("change", (ev) => {
  saveSettingsPatch({ gloss_count_mode: ev.target.value });
  renderGlossAmountControls();
});

document.getElementById("gloss-amount-slider").addEventListener("input", (ev) => {
  if (!currentSettings) return;
  const v = parseInt(ev.target.value, 10) || 1;
  const mode = currentSettings.gloss_count_mode || "fixed_count";
  if (mode === "percentage") {
    document.getElementById("gloss-amount-val").textContent = `${v}%`;
  } else {
    document.getElementById("gloss-amount-val").textContent = v === 1 ? "1 word" : `${v} words`;
  }
});

document.getElementById("gloss-amount-slider").addEventListener("change", (ev) => {
  if (!currentSettings) return;
  const v = parseInt(ev.target.value, 10) || 1;
  const mode = currentSettings.gloss_count_mode || "fixed_count";
  if (mode === "percentage") {
    saveSettingsPatch({ gloss_percentage: v });
  } else {
    saveSettingsPatch({ gloss_words_per_sentence: v });
  }
});

document.getElementById("height-slider").addEventListener("input", (ev) => {
  const v = parseInt(ev.target.value, 10) || 0;
  document.getElementById("height-val").textContent = `${v}%`;
});

document.getElementById("height-slider").addEventListener("change", (ev) => {
  const v = parseInt(ev.target.value, 10) || 0;
  saveSettingsPatch({ bottom_offset_pct: v });
});

function nudge(deltaMs) {
  if (activeTabId === null) return;
  api.tabs.sendMessage(activeTabId, { type: "DG_NUDGE_OFFSET", deltaMs }, (res) => {
    if (!api.runtime.lastError && res && res.ok) {
      updateOffsetDisplay(res.localOffsetMs || 0);
    }
  });
}

document.getElementById("btn-nudge-minus").addEventListener("click", () => nudge(-50));
document.getElementById("btn-nudge-plus").addEventListener("click", () => nudge(50));
document.getElementById("btn-reshuffle").addEventListener("click", () => {
  api.runtime.sendMessage({ type: "DG_RESHUFFLE" }, () => {
    loadState();
  });
});

loadState();
document.getElementById("conn-badge").title = `Extension v${api.runtime.getManifest().version}`;
document.getElementById("footer-ver").textContent = `Extension v${api.runtime.getManifest().version}`;
