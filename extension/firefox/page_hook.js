// Desktop Guardian — MAIN-world YouTube TimedText & Player Hook
// Observes YouTube's own authenticated /api/timedtext responses (preserving PO
// tokens automatically) and exposes caption track discovery / switching to content.js.

(function () {
  if (window.__DG_IT_SUB_PAGE_HOOK__) return;
  window.__DG_IT_SUB_PAGE_HOOK__ = true;

  const PAGE_SRC = "dg-it-sub-page";
  const CONTENT_SRC = "dg-it-sub-content";
  const capturedPotByVideo = new Map();
  let lastReportedVideoId = "";

  function postToContent(type, data) {
    try {
      window.postMessage({ source: PAGE_SRC, type, ...data }, "*");
    } catch (_) {}
  }

  function extractVideoIdFromUrl(urlStr) {
    try {
      const u = new URL(urlStr, window.location.origin);
      const v = u.searchParams.get("v");
      if (v && /^[A-Za-z0-9_-]{11}$/.test(v)) return v;
      const m = u.pathname.match(/^\/(?:shorts|live|embed)\/([A-Za-z0-9_-]{11})/);
      if (m) return m[1];
    } catch (_) {}
    return null;
  }

  function parseTimedTextUrl(urlStr) {
    try {
      const u = new URL(urlStr, window.location.origin);
      if (!u.pathname.includes("/api/timedtext")) return null;
      const v = u.searchParams.get("v") || extractVideoIdFromUrl(window.location.href);
      const lang = u.searchParams.get("lang") || "";
      const kind = u.searchParams.get("kind") || "";
      const pot = u.searchParams.get("pot") || "";
      const fmt = u.searchParams.get("fmt") || "";
      if (v && pot) {
        capturedPotByVideo.set(v, pot);
      }
      return { videoId: v, lang, isAsr: kind === "asr", pot, fmt, href: u.href };
    } catch (_) {
      return null;
    }
  }

  function emitTimedTextPayload(meta, bodyText) {
    if (!meta || !meta.videoId || !bodyText || bodyText.trim().length === 0) return;
    const trimmed = bodyText.trim();
    const format = trimmed.startsWith("{") ? "json3" : trimmed.startsWith("<") ? "xml" : "unknown";
    if (format === "unknown") return;
    postToContent("TIMEDTEXT_CAPTURED", {
      videoId: meta.videoId,
      lang: meta.lang,
      isAsr: meta.isAsr,
      format,
      body: trimmed,
    });
  }

  // 1. Hook window.fetch to passively observe YouTube's own timedtext responses
  const origFetch = window.fetch;
  if (typeof origFetch === "function") {
    window.fetch = function (input, init) {
      const urlStr = typeof input === "string" ? input : input && input.url ? input.url : "";
      const meta = parseTimedTextUrl(urlStr);
      const promise = origFetch.apply(this, arguments);
      if (meta) {
        promise
          .then((resp) => {
            if (!resp || !resp.ok) return;
            return resp
              .clone()
              .text()
              .then((txt) => emitTimedTextPayload(meta, txt))
              .catch(() => {});
          })
          .catch(() => {});
      }
      return promise;
    };
  }

  // 2. Hook XMLHttpRequest as well (YouTube switches between XHR and fetch across experiments)
  const origOpen = XMLHttpRequest.prototype.open;
  const origSend = XMLHttpRequest.prototype.send;
  XMLHttpRequest.prototype.open = function (method, url) {
    this.__dgTimedTextMeta = typeof url === "string" ? parseTimedTextUrl(url) : null;
    return origOpen.apply(this, arguments);
  };
  XMLHttpRequest.prototype.send = function () {
    if (this.__dgTimedTextMeta) {
      const meta = this.__dgTimedTextMeta;
      this.addEventListener("load", function () {
        try {
          if (this.status >= 200 && this.status < 300 && typeof this.responseText === "string") {
            emitTimedTextPayload(meta, this.responseText);
          }
        } catch (_) {}
      });
    }
    return origSend.apply(this, arguments);
  };

  function getPlayerElement() {
    return document.getElementById("movie_player") || document.querySelector(".html5-video-player");
  }

  function readCaptionTracks() {
    const curVid = extractVideoIdFromUrl(window.location.href);
    let pr = null;
    const player = getPlayerElement();
    if (player && typeof player.getPlayerResponse === "function") {
      try {
        pr = player.getPlayerResponse();
      } catch (_) {}
    }
    if (!pr || (curVid && pr.videoDetails && pr.videoDetails.videoId !== curVid)) {
      if (
        window.ytInitialPlayerResponse &&
        (!curVid ||
          !window.ytInitialPlayerResponse.videoDetails ||
          window.ytInitialPlayerResponse.videoDetails.videoId === curVid)
      ) {
        pr = window.ytInitialPlayerResponse;
      }
    }
    if (!pr) return null;
    const videoId = (pr.videoDetails && pr.videoDetails.videoId) || curVid;
    if (!videoId) return null;

    const rawTracks =
      (pr.captions &&
        pr.captions.playerCaptionsTracklistRenderer &&
        pr.captions.playerCaptionsTracklistRenderer.captionTracks) ||
      [];

    const tracks = rawTracks
      .filter((t) => t && t.languageCode && t.baseUrl)
      .map((t) => ({
        lang_code: String(t.languageCode),
        is_asr: t.kind === "asr" || String(t.vssId || "").startsWith("a."),
        name:
          (t.name &&
            (t.name.simpleText ||
              (Array.isArray(t.name.runs) ? t.name.runs.map((r) => r.text).join("") : ""))) ||
          String(t.languageCode),
        vssId: String(t.vssId || ""),
        baseUrl: String(t.baseUrl),
        kind: String(t.kind || ""),
      }));

    return { videoId, tracks };
  }

  function announceTracks(force) {
    const info = readCaptionTracks();
    if (!info) return;
    if (!force && info.videoId === lastReportedVideoId && info.tracks.length === 0) return;
    lastReportedVideoId = info.videoId;
    postToContent("TRACKS_DISCOVERED", info);
  }

  async function requestTrackLoad(videoId, track) {
    if (!track || !track.baseUrl) return;

    // Strategy A: Ask YouTube's own player to select the Italian track so YouTube
    // performs an authenticated timedtext fetch with a fresh BotGuard PO token.
    const player = getPlayerElement();
    if (player) {
      try {
        if (typeof player.loadModule === "function") {
          player.loadModule("captions");
        }
        if (typeof player.setOption === "function") {
          player.setOption("captions", "track", {
            languageCode: track.lang_code,
            vssId: track.vssId || (track.is_asr ? `a.${track.lang_code}` : `.${track.lang_code}`),
            kind: track.kind || (track.is_asr ? "asr" : ""),
          });
        }
      } catch (_) {}
    }

    // Strategy B: Direct same-origin json3 fetch using baseUrl (+ captured pot if available).
    try {
      const u = new URL(track.baseUrl, window.location.origin);
      u.searchParams.set("fmt", "json3");
      const pot = capturedPotByVideo.get(videoId);
      if (pot && !u.searchParams.has("pot")) {
        u.searchParams.set("pot", pot);
      }
      const resp = await origFetch(u.href, { credentials: "same-origin" });
      if (resp && resp.ok) {
        const text = await resp.text();
        if (text && text.trim().length > 0) {
          emitTimedTextPayload(
            { videoId, lang: track.lang_code, isAsr: !!track.is_asr },
            text
          );
        }
      }
    } catch (_) {}
  }

  window.addEventListener("message", (ev) => {
    if (ev.source !== window || !ev.data || ev.data.source !== CONTENT_SRC) return;
    if (ev.data.type === "QUERY_TRACKS") {
      announceTracks(true);
    } else if (ev.data.type === "LOAD_TRACK") {
      void requestTrackLoad(ev.data.videoId, ev.data.track);
    }
  });

  window.addEventListener("yt-navigate-finish", () => {
    lastReportedVideoId = "";
    setTimeout(() => announceTracks(true), 250);
    setTimeout(() => announceTracks(true), 1200);
  });
  window.addEventListener("yt-page-data-updated", () => {
    setTimeout(() => announceTracks(true), 200);
  });
  document.addEventListener("DOMContentLoaded", () => {
    setTimeout(() => announceTracks(true), 300);
  });
})();
