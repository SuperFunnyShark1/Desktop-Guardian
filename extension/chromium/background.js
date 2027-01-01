// Desktop Guardian — Italian Learning Subtitles Background Bridge
// Bridges YouTube content scripts and popup to guard-ext-host.exe via Native Messaging.

const api = typeof browser !== "undefined" ? browser : chrome;
const NATIVE_HOST_NAME = "com.desktopguardian.subtitles";
const SETTINGS_POLL_MS = 10000;

let nativePort = null;
let reqCounter = 1;
const pending = new Map();
let cachedSettings = null;
let cachedSettingsJson = "";
let lastHostError = null;
const tabVideoState = new Map();

function detectBrowserName() {
  const ua = (navigator.userAgent || "").toLowerCase();
  if (ua.includes("vivaldi")) return "Vivaldi";
  if (ua.includes("edg/")) return "Microsoft Edge";
  if (ua.includes("firefox")) return "Mozilla Firefox";
  if (typeof navigator.brave !== "undefined") return "Brave";
  if (ua.includes("chrome")) return "Google Chrome";
  return "Browser";
}

function failAllPending(reason) {
  for (const [, entry] of pending) {
    clearTimeout(entry.timer);
    entry.resolve({ ok: false, error: reason, error_code: "host_disconnected" });
  }
  pending.clear();
}

function ensureNativePort() {
  if (nativePort) return nativePort;
  try {
    nativePort = api.runtime.connectNative(NATIVE_HOST_NAME);
    lastHostError = null;
  } catch (err) {
    lastHostError = String(err && err.message ? err.message : err);
    nativePort = null;
    return null;
  }

  nativePort.onMessage.addListener((msg) => {
    if (!msg || typeof msg !== "object") return;
    const id = msg.id;
    if (id && pending.has(id)) {
      const entry = pending.get(id);
      pending.delete(id);
      clearTimeout(entry.timer);
      entry.resolve(msg);
    }
  });

  nativePort.onDisconnect.addListener(() => {
    const err = api.runtime.lastError ? api.runtime.lastError.message : "Native host disconnected";
    lastHostError = err;
    nativePort = null;
    failAllPending(err);
  });

  return nativePort;
}

function sendNative(payload, timeoutMs = 15000) {
  return new Promise((resolve) => {
    const port = ensureNativePort();
    if (!port) {
      resolve({
        ok: false,
        error: lastHostError || "Could not connect to Desktop Guardian Native Messaging host",
        error_code: "host_connect_failed",
      });
      return;
    }
    const id = String(reqCounter++);
    const timer = setTimeout(() => {
      if (pending.has(id)) {
        pending.delete(id);
        resolve({ ok: false, error: "Native host request timed out", error_code: "timeout" });
      }
    }, timeoutMs);

    pending.set(id, { resolve, timer });
    try {
      port.postMessage({ id, ...payload });
    } catch (err) {
      clearTimeout(timer);
      pending.delete(id);
      nativePort = null;
      resolve({
        ok: false,
        error: String(err && err.message ? err.message : err),
        error_code: "post_failed",
      });
    }
  });
}

function broadcastSettingsIfChanged(settings) {
  if (!settings || typeof settings !== "object") return;
  const serialized = JSON.stringify(settings);
  if (serialized === cachedSettingsJson) return;
  cachedSettings = settings;
  cachedSettingsJson = serialized;

  api.tabs.query({ url: ["https://www.youtube.com/*", "https://m.youtube.com/*"] }, (tabs) => {
    if (!Array.isArray(tabs)) return;
    for (const tab of tabs) {
      if (typeof tab.id === "number") {
        try {
          api.tabs.sendMessage(tab.id, { type: "DG_SETTINGS_UPDATED", settings }, () => {
            // Ignore tabs where content script isn't active yet
            void api.runtime.lastError;
          });
        } catch (_) {}
      }
    }
  });
}

async function pollSettingsHeartbeat() {
  const res = await sendNative(
    {
      type: "ping",
      browser: detectBrowserName(),
      extension_version: api.runtime.getManifest().version,
    },
    5000
  );
  if (res && res.ok && res.data && res.data.settings) {
    broadcastSettingsIfChanged(res.data.settings);
  }
}

setInterval(() => {
  void pollSettingsHeartbeat();
}, SETTINGS_POLL_MS);

// Initial ping on worker startup
void pollSettingsHeartbeat();

api.tabs.onRemoved.addListener((tabId) => {
  tabVideoState.delete(tabId);
});

api.runtime.onMessage.addListener((message, sender, sendResponse) => {
  if (!message || typeof message !== "object") return false;
  const tabId = sender && sender.tab ? sender.tab.id : null;

  (async () => {
    switch (message.type) {
      case "DG_CHECK_VIDEO": {
        const res = await sendNative({
          type: "check_video",
          video_id: message.videoId,
          caption_tracks: message.captionTracks || [],
          sample_text: message.sampleText || null,
          browser: detectBrowserName(),
        });
        if (res && res.ok && res.data) {
          if (res.data.settings) {
            broadcastSettingsIfChanged(res.data.settings);
          }
          if (tabId !== null) {
            tabVideoState.set(tabId, {
              videoId: message.videoId,
              isItalian: !!res.data.is_italian,
              status: res.data.video_status,
              detectedLanguage: res.data.detected_language || null,
              updatedAt: Date.now(),
            });
          }
        }
        sendResponse(res);
        return;
      }

      case "DG_GLOSS_BATCH": {
        const res = await sendNative(
          {
            type: "gloss_batch",
            video_id: message.videoId,
            sentences: message.sentences || [],
            context_prefix: message.contextPrefix || [],
            context_suffix: message.contextSuffix || [],
            session_seed_override:
              typeof message.sessionSeed === "number" ? message.sessionSeed : null,
            prefer_content_words_override:
              typeof message.preferContentWords === "boolean"
                ? message.preferContentWords
                : null,
            include_full_english: !!message.includeFullEnglish,
          },
          25000
        );
        sendResponse(res);
        return;
      }

      case "DG_GLOSS_WORD": {
        const res = await sendNative(
          {
            type: "gloss_word",
            video_id: message.videoId,
            sentence_index: message.sentenceIndex || 0,
            sentence_text: message.sentenceText || "",
            char_start: message.charStart || 0,
            char_end: message.charEnd || 0,
            context_before: message.contextBefore || [],
            context_after: message.contextAfter || [],
          },
          15000
        );
        sendResponse(res);
        return;
      }

      case "DG_GET_STATUS": {
        const res = await sendNative({ type: "get_status" }, 6000);
        if (res && res.ok && res.data && res.data.settings) {
          broadcastSettingsIfChanged(res.data.settings);
        }
        let activeTabState = null;
        if (typeof message.tabId === "number") {
          activeTabState = tabVideoState.get(message.tabId) || null;
        }
        sendResponse({ ...res, tabState: activeTabState, browser: detectBrowserName() });
        return;
      }

      case "DG_UPDATE_SETTINGS": {
        const res = await sendNative({
          type: "update_settings",
          settings: message.settings,
        });
        if (res && res.ok && res.data && res.data.settings) {
          broadcastSettingsIfChanged(res.data.settings);
        }
        sendResponse(res);
        return;
      }

      case "DG_RESHUFFLE": {
        const res = await sendNative({ type: "reshuffle" });
        if (res && res.ok && res.data && res.data.settings) {
          broadcastSettingsIfChanged(res.data.settings);
        }
        sendResponse(res);
        return;
      }

      case "DG_TAB_STATUS_REPORT": {
        if (tabId !== null) {
          tabVideoState.set(tabId, {
            videoId: message.videoId || null,
            isItalian: !!message.isItalian,
            statusLabel: message.statusLabel || "",
            trackLabel: message.trackLabel || "",
            localOffsetMs: message.localOffsetMs || 0,
            updatedAt: Date.now(),
          });
        }
        sendResponse({ ok: true });
        return;
      }

      default:
        sendResponse({ ok: false, error: "unknown message type" });
    }
  })();

  return true;
});
