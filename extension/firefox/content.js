// Desktop Guardian — YouTube Italian Learning Subtitles Content Script
// Safe DOM rendering (textContent only, never innerHTML), SPA navigation,
// rolling ASR sentence reconstruction, batched Native Messaging glossing.

(function () {
  if (window.__DG_IT_SUB_CONTENT__) return;
  window.__DG_IT_SUB_CONTENT__ = true;

  // `chrome.*` supports callbacks + lastError in every target browser (Firefox included).
  const api = typeof chrome !== "undefined" ? chrome : browser;
  const PAGE_SRC = "dg-it-sub-page";
  const CONTENT_SRC = "dg-it-sub-content";
  // Small batches so the first translated lines show up quickly and replies stay far
  // below the 64 KB IPC cap even with many words per sentence.
  const BATCH_SIZE = 3;
  const PREFETCH_BATCHES = 10;
  const MAX_IN_FLIGHT_BATCHES = 3;
  const GLOSS_RETRY_MS = 2000;

  // In Firefox (where MV3 world:MAIN isn't declared in manifest), inject page_hook.js cleanly
  if (api.runtime && api.runtime.getURL && api.runtime.getURL("").startsWith("moz-extension:")) {
    try {
      const s = document.createElement("script");
      s.src = api.runtime.getURL("page_hook.js");
      s.async = false;
      (document.head || document.documentElement).appendChild(s);
      s.onload = () => s.remove();
    } catch (_) {}
  }

  let settings = {
    enabled: true,
    prefer_manual_it_track: true,
    prefer_content_words: true,
    show_full_sentence_on_hover: false,
    contextual_ai_translation: true,
    gloss_count_mode: "fixed_count",
    gloss_words_per_sentence: 1,
    gloss_percentage: 20,
    session_seed: 1,
    timing_offset_ms: 0,
    min_cue_duration_ms: 1200,
    max_cue_duration_ms: 6500,
    max_chars_per_line: 62,
    font_family: "Segoe UI, Inter, system-ui, -apple-system, sans-serif",
    font_size_px: 26,
    font_weight: 500,
    line_height_pct: 135,
    letter_spacing_tenths_px: 2,
    text_color: "#FFFFFF",
    gloss_color: "#FFD166",
    highlight_glossed_word: true,
    bg_color: "#0B1018",
    bg_opacity_pct: 78,
    border_radius_px: 10,
    padding_x_px: 16,
    padding_y_px: 8,
    text_shadow_enabled: true,
    text_outline_px: 0,
    bottom_offset_pct: 9,
  };

  let currentVideoId = null;
  let discoveredTracks = [];
  let isItalianConfirmed = false;
  let statusLabel = "Idle";
  let activeTrackLabel = "";
  let fallbackCheckedWithSample = false;
  let rawEvents = [];
  let sentences = [];
  let glossByIndex = new Map();
  // User-clicked word translations keyed by `${sentenceIndex}:${charStart}:${charEnd}`
  let clickedWordGlosses = new Map();
  let inFlightBatches = new Set();
  // Bumped whenever cached glosses become invalid, so late replies computed with
  // previous settings (or for a previous sentence split) are discarded.
  let glossEpoch = 0;
  let glossRetryAt = 0;
  let lastPrefetchIndex = -1;
  let perVideoOffsetMs = 0;

  let overlayLayer = null;
  let subtitleBox = null;
  let hoverTip = null;
  let toastEl = null;
  let toastTimer = null;
  let lastRenderedKey = "";
  let rafId = null;

  function postToPage(type, data) {
    window.postMessage({ source: CONTENT_SRC, type, ...data }, "*");
  }

  function extractVideoIdFromLocation() {
    try {
      const u = new URL(window.location.href);
      if (u.pathname === "/watch") {
        const v = u.searchParams.get("v");
        if (v && /^[A-Za-z0-9_-]{11}$/.test(v)) return v;
      }
      const m = u.pathname.match(/^\/(?:shorts|live|embed)\/([A-Za-z0-9_-]{11})/);
      if (m) return m[1];
    } catch (_) {}
    return null;
  }

  function hexToRgba(hex, opacityPct) {
    const clean = String(hex || "#0B1018").replace(/^#/, "");
    const alpha = Math.max(0, Math.min(100, Number(opacityPct) || 0)) / 100;
    if (/^[0-9a-fA-F]{6}$/.test(clean)) {
      const r = parseInt(clean.slice(0, 2), 16);
      const g = parseInt(clean.slice(2, 4), 16);
      const b = parseInt(clean.slice(4, 6), 16);
      return `rgba(${r}, ${g}, ${b}, ${alpha.toFixed(2)})`;
    }
    return `rgba(11, 16, 24, ${alpha.toFixed(2)})`;
  }

  function getPlayerContainer() {
    return document.querySelector(".html5-video-player");
  }

  function getVideoElement() {
    return document.querySelector("video.html5-main-video") || document.querySelector("video");
  }

  function ensureOverlayMounted() {
    const player = getPlayerContainer();
    if (!player) return false;
    // Styles are re-applied by applySettings() only when settings actually change.
    if (overlayLayer && overlayLayer.parentElement === player) return true;
    if (overlayLayer) {
      overlayLayer.remove();
    }

    overlayLayer = document.createElement("div");
    overlayLayer.id = "dg-it-subtitle-layer";
    overlayLayer.className = "dg-it-sub-layer";

    subtitleBox = document.createElement("div");
    subtitleBox.className = "dg-it-sub-box dg-it-hidden";
    subtitleBox.addEventListener("click", (ev) => {
      if (!settings.show_full_sentence_on_hover) return;
      ev.stopPropagation();
      subtitleBox.classList.toggle("dg-it-clicked");
    });

    hoverTip = document.createElement("div");
    hoverTip.className = "dg-it-hover-tip";

    toastEl = document.createElement("div");
    toastEl.className = "dg-it-toast";

    overlayLayer.appendChild(subtitleBox);
    overlayLayer.appendChild(hoverTip);
    player.appendChild(overlayLayer);
    player.appendChild(toastEl);
    applyStylesToOverlay();
    return true;
  }

  function setNativeCaptionHidden(hide) {
    const player = getPlayerContainer();
    if (!player) return;
    // Runs every frame: only touch the DOM on an actual change.
    if (player.classList.contains("dg-it-sub-active") === hide) return;
    player.classList.toggle("dg-it-sub-active", hide);
  }

  function applyStylesToOverlay() {
    if (!overlayLayer) return;
    const s = settings;
    overlayLayer.style.setProperty("--dg-font-family", s.font_family);
    overlayLayer.style.setProperty("--dg-font-size", `${s.font_size_px}px`);
    overlayLayer.style.setProperty("--dg-font-weight", String(s.font_weight));
    overlayLayer.style.setProperty("--dg-line-height", String((s.line_height_pct || 135) / 100));
    overlayLayer.style.setProperty(
      "--dg-letter-spacing",
      `${((s.letter_spacing_tenths_px || 0) / 10).toFixed(1)}px`
    );
    overlayLayer.style.setProperty("--dg-text-color", s.text_color);
    overlayLayer.style.setProperty("--dg-gloss-color", s.gloss_color);
    overlayLayer.style.setProperty("--dg-bg-rgba", hexToRgba(s.bg_color, s.bg_opacity_pct));
    overlayLayer.style.setProperty("--dg-radius", `${s.border_radius_px}px`);
    overlayLayer.style.setProperty("--dg-pad-x", `${s.padding_x_px}px`);
    overlayLayer.style.setProperty("--dg-pad-y", `${s.padding_y_px}px`);
    overlayLayer.style.setProperty("--dg-bottom", `${s.bottom_offset_pct}%`);
    overlayLayer.style.setProperty("--dg-max-ch", `${s.max_chars_per_line || 62}ch`);
    overlayLayer.style.setProperty(
      "--dg-text-shadow",
      s.text_shadow_enabled ? "0 2px 6px rgba(0,0,0,0.88), 0 0 2px rgba(0,0,0,0.9)" : "none"
    );
    overlayLayer.style.setProperty(
      "--dg-outline",
      s.text_outline_px > 0 ? `${s.text_outline_px}px rgba(0,0,0,0.85)` : "0px transparent"
    );
  }

  function showToast(msg, durationMs = 1500) {
    if (!toastEl) return;
    toastEl.textContent = msg;
    toastEl.classList.add("dg-it-toast-show");
    if (toastTimer) clearTimeout(toastTimer);
    toastTimer = setTimeout(() => {
      if (toastEl) toastEl.classList.remove("dg-it-toast-show");
    }, durationMs);
  }

  function reportStatusToBackground() {
    try {
      api.runtime.sendMessage({
        type: "DG_TAB_STATUS_REPORT",
        videoId: currentVideoId,
        isItalian: isItalianConfirmed,
        statusLabel,
        trackLabel: activeTrackLabel,
        localOffsetMs: perVideoOffsetMs,
      });
    } catch (_) {}
  }

  // =========================================================================
  // TimedText Parsing & Rolling ASR Sentence Reconstruction (mirrors Rust)
  // =========================================================================

  function parseJson3Events(body) {
    let root;
    try {
      root = JSON.parse(body);
    } catch (_) {
      return [];
    }
    if (!root || !Array.isArray(root.events)) return [];
    const out = [];
    for (const ev of root.events) {
      if (typeof ev.tStartMs !== "number" || !Array.isArray(ev.segs)) continue;
      const tStart = ev.tStartMs;
      const duration = typeof ev.dDurationMs === "number" ? ev.dDurationMs : 2000;
      const segments = [];
      for (const seg of ev.segs) {
        if (!seg || typeof seg.utf8 !== "string") continue;
        const cleaned = seg.utf8.replace(/\n/g, " ");
        if (!cleaned.trim()) continue;
        const offset = typeof seg.tOffsetMs === "number" ? seg.tOffsetMs : 0;
        segments.push({ text: cleaned, startMs: tStart + offset });
      }
      if (segments.length > 0) {
        out.push({ startMs: tStart, durationMs: duration, segments });
      }
    }
    return out;
  }

  function parseXmlEvents(body) {
    const parser = new DOMParser();
    const doc = parser.parseFromString(body, "text/xml");
    const nodes = doc.querySelectorAll("text, p");
    const out = [];
    for (const node of nodes) {
      const startAttr = node.getAttribute("start") || node.getAttribute("t");
      const durAttr = node.getAttribute("dur") || node.getAttribute("d") || "2";
      if (!startAttr) continue;
      const isMs = node.hasAttribute("t");
      const startMs = Math.round(parseFloat(startAttr) * (isMs ? 1 : 1000));
      const durationMs = Math.round(parseFloat(durAttr) * (isMs ? 1 : 1000));
      const txt = (node.textContent || "").replace(/\s+/g, " ").trim();
      if (!txt || Number.isNaN(startMs)) continue;
      out.push({
        startMs,
        durationMs: Number.isNaN(durationMs) ? 2000 : durationMs,
        segments: [{ text: txt, startMs }],
      });
    }
    return out;
  }

  function buildSentences(events) {
    const minDur = Math.max(400, Math.min(5000, settings.min_cue_duration_ms || 1200));
    const maxDur = Math.max(minDur, Math.min(15000, settings.max_cue_duration_ms || 6500));
    const maxWords = Math.max(8, Math.min(28, Math.round((settings.max_chars_per_line || 62) / 3.5)));

    const flatWords = [];
    let prevWords = [];

    for (const ev of events) {
      const evEnd = ev.startMs + Math.max(400, ev.durationMs || 2000);
      const curTokens = [];
      for (const seg of ev.segments) {
        const parts = seg.text.trim().split(/\s+/);
        for (const w of parts) {
          if (w) curTokens.push({ w, ts: seg.startMs });
        }
      }
      if (curTokens.length === 0) continue;

      const curLower = curTokens.map((t) => t.w.toLowerCase());
      let skip = 0;
      if (prevWords.length > 0) {
        const maxOv = Math.min(prevWords.length, curLower.length);
        for (let k = maxOv; k >= 1; k--) {
          let match = true;
          for (let i = 0; i < k; i++) {
            if (prevWords[prevWords.length - k + i] !== curLower[i]) {
              match = false;
              break;
            }
          }
          if (match) {
            skip = k;
            break;
          }
        }
        if (skip === 0 && prevWords.length === curLower.length && prevWords.every((v, i) => v === curLower[i])) {
          skip = curLower.length;
        }
      }

      for (let i = skip; i < curTokens.length; i++) {
        const tok = curTokens[i];
        const last = flatWords[flatWords.length - 1];
        if (last && last.w.toLowerCase() === tok.w.toLowerCase() && Math.abs(tok.ts - last.ts) <= 250) {
          continue;
        }
        flatWords.push({ w: tok.w, ts: tok.ts, evEnd });
      }
      prevWords = curLower;
    }

    const result = [];
    let buf = [];
    let sentStart = 0;
    let sentEnd = 0;
    let lastTs = 0;

    function flush() {
      if (buf.length === 0) return;
      const text = buf.join(" ").trim();
      buf = [];
      if (!text) return;
      const endClamped = Math.min(
        sentStart + maxDur,
        Math.max(sentStart + minDur, Math.max(sentEnd, sentStart + 600))
      );
      result.push({
        sentence_index: result.length,
        text,
        startMs: sentStart,
        endMs: endClamped,
      });
    }

    for (const item of flatWords) {
      if (buf.length > 0 && item.ts - lastTs >= 1100) {
        flush();
      }
      if (buf.length === 0) {
        sentStart = item.ts;
        sentEnd = item.evEnd;
      } else {
        sentEnd = Math.max(sentEnd, item.evEnd, item.ts + 500);
      }
      lastTs = item.ts;
      buf.push(item.w);

      const endsSent = /[.?!…]["”’)]?$/.test(item.w);
      const tooLong = buf.length >= maxWords || (buf.length >= 10 && sentEnd - sentStart >= maxDur);
      if (endsSent || tooLong) {
        flush();
      }
    }
    flush();

    for (let i = 0; i + 1 < result.length; i++) {
      if (result[i].endMs > result[i + 1].startMs) {
        result[i].endMs = Math.max(result[i].startMs + 300, result[i + 1].startMs);
      }
    }
    return result;
  }

  function pickItalianTrack(tracks) {
    const itTracks = tracks.filter((t) => {
      const c = String(t.lang_code || "").toLowerCase();
      return c === "it" || c.startsWith("it-") || c === "a.it";
    });
    if (itTracks.length === 0) return null;
    const manual = itTracks.find((t) => !t.is_asr);
    const asr = itTracks.find((t) => t.is_asr);
    if (settings.prefer_manual_it_track) {
      return manual || asr;
    }
    return asr || manual;
  }

  // =========================================================================
  // Gloss Batching & Safe DOM Rendering
  // =========================================================================

  function invalidateGlosses() {
    glossEpoch += 1;
    glossByIndex.clear();
    inFlightBatches.clear();
    glossRetryAt = 0;
    lastPrefetchIndex = -1;
    lastRenderedKey = "";
  }

  // Requests the first batch that is still missing at or after `centerIndex`.
  // Batches are requested one after another (each reply triggers the next), so the
  // line on screen is always translated before the prefetched ones.
  function requestGlossWindow(centerIndex) {
    if (!currentVideoId || !isItalianConfirmed || !settings.enabled) return;
    if (sentences.length === 0) return;
    if (inFlightBatches.size >= MAX_IN_FLIGHT_BATCHES || Date.now() < glossRetryAt) return;

    const firstStart = Math.floor(Math.max(0, centerIndex) / BATCH_SIZE) * BATCH_SIZE;
    for (let n = 0; n < PREFETCH_BATCHES; n++) {
      const start = firstStart + n * BATCH_SIZE;
      if (start >= sentences.length || inFlightBatches.has(start)) return;
      const batch = sentences.slice(start, start + BATCH_SIZE);
      if (batch.every((s) => glossByIndex.has(s.sentence_index))) continue;
      sendGlossBatch(start, batch, centerIndex);
      return;
    }
  }

  function sendGlossBatch(start, batch, centerIndex) {
    inFlightBatches.add(start);
    const epochAtCall = glossEpoch;
    const batchEnd = start + batch.length;
    api.runtime.sendMessage(
      {
        type: "DG_GLOSS_BATCH",
        videoId: currentVideoId,
        sentences: batch.map((s) => ({ sentence_index: s.sentence_index, text: s.text })),
        contextPrefix: sentences.slice(Math.max(0, start - 2), start).map((s) => s.text),
        contextSuffix: sentences.slice(batchEnd, batchEnd + 2).map((s) => s.text),
        sessionSeed: settings.session_seed,
        preferContentWords: settings.prefer_content_words,
        includeFullEnglish: settings.show_full_sentence_on_hover,
      },
      (resp) => {
        const failed = api.runtime.lastError || !resp || !resp.ok || !resp.data;
        // A newer generation owns both maps now: never touch them from a stale reply.
        if (epochAtCall !== glossEpoch) return;
        inFlightBatches.delete(start);
        if (failed) {
          glossRetryAt = Date.now() + GLOSS_RETRY_MS;
          return;
        }
        for (const g of resp.data.sentences || []) {
          glossByIndex.set(g.sentence_index, g);
        }
        for (const s of batch) {
          if (!glossByIndex.has(s.sentence_index)) {
            glossByIndex.set(s.sentence_index, { sentence_index: s.sentence_index, glossed_words: [] });
          }
        }
        lastRenderedKey = "";
        renderCurrentCue();
        requestGlossWindow(Math.max(centerIndex, lastPrefetchIndex));
      }
    );
  }

  function firstSentenceIndexFrom(adjustedMs) {
    // Binary search for the first sentence starting at or after adjustedMs
    let lo = 0;
    let hi = sentences.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (sentences[mid].startMs >= adjustedMs) hi = mid;
      else lo = mid + 1;
    }
    return lo < sentences.length ? lo : -1;
  }

  function currentSentenceIndex() {
    const video = getVideoElement();
    if (!video) return -1;
    const totalOffsetMs = (settings.timing_offset_ms || 0) + perVideoOffsetMs;
    return findActiveSentenceIndex(video.currentTime * 1000 - totalOffsetMs);
  }

  function findActiveSentenceIndex(adjustedMs) {
    // Binary search for sentence covering adjustedMs
    let lo = 0;
    let hi = sentences.length - 1;
    while (lo <= hi) {
      const mid = (lo + hi) >> 1;
      const s = sentences[mid];
      if (adjustedMs < s.startMs) {
        hi = mid - 1;
      } else if (adjustedMs > s.endMs) {
        lo = mid + 1;
      } else {
        return mid;
      }
    }
    return -1;
  }

  function tokenizeForClick(text) {
    // Splits text into alternating word/non-word segments with Unicode codepoint indices
    const chars = Array.from(text);
    const segs = [];
    const isLetter = (c) => /\p{L}/u.test(c);
    const isApos = (c) => c === "'" || c === "\u2019" || c === "\u02BC";
    let i = 0;
    while (i < chars.length) {
      if (!isLetter(chars[i])) {
        const start = i;
        while (i < chars.length && !isLetter(chars[i])) i++;
        segs.push({ isWord: false, start, end: i, text: chars.slice(start, i).join("") });
      } else {
        const start = i;
        i++;
        while (i < chars.length) {
          if (isLetter(chars[i])) {
            i++;
          } else if (isApos(chars[i]) && i + 1 < chars.length && isLetter(chars[i + 1])) {
            i++;
          } else if (chars[i] === "-" && i + 1 < chars.length && isLetter(chars[i + 1])) {
            i++;
          } else {
            break;
          }
        }
        segs.push({ isWord: true, start, end: i, text: chars.slice(start, i).join("") });
      }
    }
    return segs;
  }

  function handleWordClick(sentenceIdx, sentenceText, charStart, charEnd) {
    if (!currentVideoId) return;
    const key = `${sentenceIdx}:${charStart}:${charEnd}`;
    const existing = clickedWordGlosses.get(key);
    if (existing && existing.status === "ready") {
      // Toggle off on second click
      clickedWordGlosses.delete(key);
      lastRenderedKey = "";
      renderCurrentCue();
      return;
    }
    if (existing && existing.status === "loading") return;

    clickedWordGlosses.set(key, { status: "loading", gloss: "…" });
    lastRenderedKey = "";
    renderCurrentCue();

    // Gather ±2 surrounding sentences for contextual AI translation
    const arrIdx = sentences.findIndex((s) => s.sentence_index === sentenceIdx);
    const contextBefore = [];
    const contextAfter = [];
    if (arrIdx >= 0) {
      for (let k = Math.max(0, arrIdx - 2); k < arrIdx; k++) {
        contextBefore.push(sentences[k].text);
      }
      for (let k = arrIdx + 1; k <= Math.min(sentences.length - 1, arrIdx + 2); k++) {
        contextAfter.push(sentences[k].text);
      }
    }

    const vidAtCall = currentVideoId;
    const sentencesAtCall = sentences;
    api.runtime.sendMessage(
      {
        type: "DG_GLOSS_WORD",
        videoId: vidAtCall,
        sentenceIndex: sentenceIdx,
        sentenceText,
        charStart,
        charEnd,
        contextBefore,
        contextAfter,
      },
      (resp) => {
        const transportErr = api.runtime.lastError;
        if (vidAtCall !== currentVideoId || sentencesAtCall !== sentences) return;
        if (transportErr || !resp || !resp.ok || !resp.data || !resp.data.gloss) {
          clickedWordGlosses.delete(key);
          const noMatch = !transportErr && resp && (resp.ok || resp.error_code === "gloss_failed");
          showToast(
            noMatch
              ? "No translation available for that word"
              : "Desktop Guardian did not answer \u2014 click the word again",
            2500
          );
        } else {
          const cur = currentSentenceIndex();
          if (cur < 0 || sentences[cur].sentence_index !== sentenceIdx) {
            // The line already left the screen: still show the requested translation.
            const word = Array.from(sentenceText).slice(charStart, charEnd).join("");
            showToast(`${word} = ${resp.data.gloss}`, 3500);
          }
          clickedWordGlosses.set(key, {
            status: "ready",
            gloss: resp.data.gloss,
            lemma: resp.data.lemma || null,
          });
        }
        lastRenderedKey = "";
        renderCurrentCue();
      }
    );
  }

  function renderSubtitleDom(sentence, glossed) {
    if (!subtitleBox) return;
    // Clear existing child nodes safely (never innerHTML)
    while (subtitleBox.firstChild) {
      subtitleBox.removeChild(subtitleBox.firstChild);
    }

    const text = (glossed && glossed.original_text) || sentence.text;
    const autoSpans = [];
    if (glossed && Array.isArray(glossed.glossed_words) && glossed.glossed_words.length > 0) {
      for (const sp of glossed.glossed_words) {
        if (sp && sp.gloss) autoSpans.push(sp);
      }
    } else if (
      glossed &&
      glossed.gloss &&
      typeof glossed.chosen_char_start === "number" &&
      typeof glossed.chosen_char_end === "number"
    ) {
      autoSpans.push({
        char_start: glossed.chosen_char_start,
        char_end: glossed.chosen_char_end,
        gloss: glossed.gloss,
      });
    }

    const segs = tokenizeForClick(text);
    for (const seg of segs) {
      if (!seg.isWord) {
        subtitleBox.appendChild(document.createTextNode(seg.text));
        continue;
      }

      const autoMatch = autoSpans.find(
        (sp) => seg.start < sp.char_end && seg.end > sp.char_start
      );
      const clickKey = `${sentence.sentence_index}:${seg.start}:${seg.end}`;
      const clicked = clickedWordGlosses.get(clickKey);

      const wordSpan = document.createElement("span");
      wordSpan.className = "dg-it-clickable-word";
      if (autoMatch && settings.highlight_glossed_word) {
        wordSpan.classList.add("dg-it-word-highlight");
      }
      wordSpan.textContent = seg.text;
      wordSpan.title = autoMatch
        ? `${seg.text} (${autoMatch.gloss})`
        : "Click to translate in context";
      wordSpan.addEventListener("click", (ev) => {
        ev.stopPropagation();
        if (autoMatch) return;
        handleWordClick(sentence.sentence_index, text, seg.start, seg.end);
      });
      subtitleBox.appendChild(wordSpan);

      if (autoMatch) {
        const glossSpan = document.createElement("span");
        glossSpan.className = "dg-it-gloss";
        glossSpan.textContent = ` (${autoMatch.gloss})`;
        subtitleBox.appendChild(glossSpan);
      } else if (clicked) {
        const clickSpan = document.createElement("span");
        clickSpan.className = "dg-it-gloss-clicked";
        clickSpan.textContent = ` (${clicked.gloss})`;
        subtitleBox.appendChild(clickSpan);
      }
    }

    // Optional hover/click full sentence / lemma tooltip
    if (hoverTip) {
      hoverTip.classList.remove("dg-it-tip-enabled");
      hoverTip.textContent = "";
      if (settings.show_full_sentence_on_hover && glossed) {
        const parts = [];
        if (glossed.full_english) parts.push(glossed.full_english);
        if (glossed.lemma && glossed.chosen_word && glossed.lemma !== glossed.chosen_word.toLowerCase()) {
          parts.push(`lemma: ${glossed.lemma}`);
        }
        if (parts.length > 0) {
          hoverTip.textContent = parts.join("  •  ");
          hoverTip.classList.add("dg-it-tip-enabled");
        }
      }
    }

    subtitleBox.classList.remove("dg-it-hidden");
  }

  function renderCurrentCue() {
    if (!settings.enabled || !isItalianConfirmed || sentences.length === 0) {
      setNativeCaptionHidden(false);
      if (subtitleBox) subtitleBox.classList.add("dg-it-hidden");
      return;
    }

    if (!ensureOverlayMounted()) return;
    setNativeCaptionHidden(true);

    const video = getVideoElement();
    if (!video) return;

    const totalOffsetMs = (settings.timing_offset_ms || 0) + perVideoOffsetMs;
    const adjustedMs = video.currentTime * 1000 - totalOffsetMs;
    const idx = findActiveSentenceIndex(adjustedMs);

    if (idx < 0) {
      if (lastRenderedKey !== "EMPTY") {
        lastRenderedKey = "EMPTY";
        subtitleBox.classList.add("dg-it-hidden");
        subtitleBox.classList.remove("dg-it-clicked");
      }
      // Prefetch upcoming batch even during brief silence gaps
      const upcoming = firstSentenceIndexFrom(adjustedMs);
      if (upcoming >= 0 && (upcoming !== lastPrefetchIndex || !glossByIndex.has(upcoming))) {
        lastPrefetchIndex = upcoming;
        requestGlossWindow(upcoming);
      }
      return;
    }

    const sentence = sentences[idx];
    const glossed = glossByIndex.get(sentence.sentence_index) || null;
    if (!glossed || idx !== lastPrefetchIndex) {
      lastPrefetchIndex = idx;
      requestGlossWindow(idx);
    }

    // Word clicks reset lastRenderedKey themselves, so they don't need to be in the key.
    const autoCount = glossed && Array.isArray(glossed.glossed_words) ? glossed.glossed_words.length : 0;
    const key = `${sentence.sentence_index}:${autoCount}:${glossed ? glossed.gloss || "raw" : "pending"}:${settings.session_seed}:${settings.highlight_glossed_word}:${settings.show_full_sentence_on_hover}`;
    if (key === lastRenderedKey) return;
    lastRenderedKey = key;
    subtitleBox.classList.remove("dg-it-clicked");
    renderSubtitleDom(sentence, glossed);
  }

  function startSyncLoop() {
    if (rafId !== null) return;
    const tick = () => {
      renderCurrentCue();
      rafId = window.requestAnimationFrame(tick);
    };
    rafId = window.requestAnimationFrame(tick);
  }

  function stopSyncLoop() {
    if (rafId !== null) {
      window.cancelAnimationFrame(rafId);
      rafId = null;
    }
  }

  // =========================================================================
  // Video Lifecycle & Italian Detection Flow
  // =========================================================================

  // Merges settings from the service and drops everything computed with the old ones.
  function applySettings(next) {
    const prev = settings;
    settings = { ...settings, ...next };
    applyStylesToOverlay();
    const changed = (...keys) => keys.some((k) => prev[k] !== settings[k]);
    const segChanged = changed("min_cue_duration_ms", "max_cue_duration_ms", "max_chars_per_line");
    const glossChanged = changed(
      "session_seed",
      "prefer_content_words",
      "show_full_sentence_on_hover",
      "contextual_ai_translation",
      "gloss_count_mode",
      "gloss_words_per_sentence",
      "gloss_percentage"
    );
    if (segChanged && rawEvents.length > 0) {
      sentences = buildSentences(rawEvents);
      clickedWordGlosses.clear();
    }
    if (segChanged || glossChanged) invalidateGlosses();
    lastRenderedKey = "";
    return {
      enabledChanged: changed("enabled"),
      trackPrefChanged: changed("prefer_manual_it_track"),
    };
  }

  function resetVideoState(newVideoId) {
    stopSyncLoop();
    currentVideoId = newVideoId;
    discoveredTracks = [];
    isItalianConfirmed = false;
    fallbackCheckedWithSample = false;
    rawEvents = [];
    sentences = [];
    invalidateGlosses();
    clickedWordGlosses.clear();
    perVideoOffsetMs = 0;
    activeTrackLabel = "";
    statusLabel = newVideoId ? "Checking language..." : "Not on video page";
    setNativeCaptionHidden(false);
    if (subtitleBox) subtitleBox.classList.add("dg-it-hidden");
    reportStatusToBackground();
  }

  function checkCurrentVideoWithService(sampleText) {
    if (!currentVideoId) return;
    const vid = currentVideoId;
    const metaTracks = discoveredTracks.map((t) => ({
      lang_code: t.lang_code,
      is_asr: !!t.is_asr,
      name: t.name || t.lang_code,
    }));

    api.runtime.sendMessage(
      {
        type: "DG_CHECK_VIDEO",
        videoId: vid,
        captionTracks: metaTracks,
        sampleText: sampleText || null,
      },
      (resp) => {
        if (api.runtime.lastError || !resp || !resp.ok || !resp.data) {
          statusLabel = "Paused/Error (Desktop Guardian service unreachable)";
          setNativeCaptionHidden(false);
          reportStatusToBackground();
          return;
        }
        if (vid !== currentVideoId) return;

        if (resp.data.settings) {
          applySettings(resp.data.settings);
        }

        const st = resp.data.video_status || {};
        if (resp.data.is_italian) {
          isItalianConfirmed = true;
          statusLabel = "Italian detected — subtitles active";
          const chosenTrack = pickItalianTrack(discoveredTracks);
          if (chosenTrack) {
            activeTrackLabel = `${chosenTrack.name || chosenTrack.lang_code} (${chosenTrack.is_asr ? "auto" : "manual"})`;
            if (sentences.length === 0) {
              postToPage("LOAD_TRACK", { videoId: vid, track: chosenTrack });
            } else {
              requestGlossWindow(Math.max(0, currentSentenceIndex()));
              startSyncLoop();
            }
          } else {
            statusLabel = "No Italian subtitles available";
            isItalianConfirmed = false;
            setNativeCaptionHidden(false);
          }
          reportStatusToBackground();
        } else {
          isItalianConfirmed = false;
          if (st.state === "disabled") {
            statusLabel = "Disabled";
          } else if (st.state === "no_italian_subtitles") {
            statusLabel = "No Italian subtitles available";
          } else if (st.state === "paused_or_error") {
            statusLabel = `Paused/Error (${st.reason || "unavailable"})`;
          } else {
            statusLabel = st.detected_language
              ? `Not Italian (${st.detected_language})`
              : "Not Italian";
            // Smart fallback: if title was short/neutral and an Italian track exists,
            // load the track silently to sample text for lingua verification inside guard-service.
            const itTrack = pickItalianTrack(discoveredTracks);
            if (!fallbackCheckedWithSample && itTrack && settings.enabled) {
              fallbackCheckedWithSample = true;
              postToPage("LOAD_TRACK", { videoId: vid, track: itTrack });
            }
          }
          setNativeCaptionHidden(false);
          if (subtitleBox) subtitleBox.classList.add("dg-it-hidden");
          reportStatusToBackground();
        }
      }
    );
  }

  function handleNavigation() {
    const vid = extractVideoIdFromLocation();
    if (vid === currentVideoId) return;
    resetVideoState(vid);
    if (vid) {
      postToPage("QUERY_TRACKS", {});
      // Also run initial service check even before tracks arrive
      setTimeout(() => {
        if (currentVideoId === vid && discoveredTracks.length === 0) {
          checkCurrentVideoWithService(null);
        }
      }, 900);
    } else {
      stopSyncLoop();
    }
  }

  // Listen for MAIN-world page_hook messages
  window.addEventListener("message", (ev) => {
    if (ev.source !== window || !ev.data || ev.data.source !== PAGE_SRC) return;
    const msg = ev.data;

    if (msg.type === "TRACKS_DISCOVERED") {
      if (!msg.videoId || msg.videoId !== currentVideoId) {
        if (msg.videoId && msg.videoId === extractVideoIdFromLocation()) {
          resetVideoState(msg.videoId);
        } else {
          return;
        }
      }
      discoveredTracks = Array.isArray(msg.tracks) ? msg.tracks : [];
      checkCurrentVideoWithService(null);
    } else if (msg.type === "TIMEDTEXT_CAPTURED") {
      if (!msg.videoId || msg.videoId !== currentVideoId) return;
      const lang = String(msg.lang || "").toLowerCase();
      if (!(lang === "it" || lang.startsWith("it-") || lang === "a.it")) return;

      const parsed =
        msg.format === "json3" ? parseJson3Events(msg.body) : parseXmlEvents(msg.body);
      if (parsed.length === 0) return;

      // Prefer manual over ASR if we already loaded a manual track and settings prefer manual
      if (
        rawEvents.length > 0 &&
        settings.prefer_manual_it_track &&
        msg.isAsr &&
        activeTrackLabel.includes("(manual)")
      ) {
        return;
      }

      rawEvents = parsed;
      sentences = buildSentences(rawEvents);
      invalidateGlosses();
      clickedWordGlosses.clear();
      activeTrackLabel = `${msg.lang} (${msg.isAsr ? "auto" : "manual"})`;

      if (!isItalianConfirmed) {
        // Send sample of first ~6 sentences to guard-service lingua detector to confirm Italian
        const sample = sentences
          .slice(0, 6)
          .map((s) => s.text)
          .join(" ")
          .slice(0, 600);
        if (sample.length >= 15) {
          checkCurrentVideoWithService(sample);
        }
        return;
      }

      statusLabel = "Italian detected — subtitles active";
      reportStatusToBackground();
      startSyncLoop();
      requestGlossWindow(Math.max(0, currentSentenceIndex()));
    }
  });

  // Listen for live settings updates & popup commands from background.js
  api.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
    if (!msg || typeof msg !== "object") return false;
    if (msg.type === "DG_SETTINGS_UPDATED" && msg.settings) {
      const { enabledChanged, trackPrefChanged } = applySettings(msg.settings);

      if (!settings.enabled) {
        setNativeCaptionHidden(false);
        if (subtitleBox) subtitleBox.classList.add("dg-it-hidden");
        statusLabel = "Disabled";
        reportStatusToBackground();
      } else if (enabledChanged && currentVideoId) {
        checkCurrentVideoWithService(null);
      } else if (trackPrefChanged && currentVideoId && isItalianConfirmed) {
        const track = pickItalianTrack(discoveredTracks);
        if (track) {
          rawEvents = [];
          sentences = [];
          invalidateGlosses();
          clickedWordGlosses.clear();
          activeTrackLabel = "";
          postToPage("LOAD_TRACK", { videoId: currentVideoId, track });
        }
      } else {
        renderCurrentCue();
      }
      sendResponse({ ok: true });
      return true;
    }

    if (msg.type === "DG_NUDGE_OFFSET") {
      perVideoOffsetMs = Math.max(-5000, Math.min(5000, perVideoOffsetMs + (msg.deltaMs || 0)));
      lastRenderedKey = "";
      renderCurrentCue();
      const total = (settings.timing_offset_ms || 0) + perVideoOffsetMs;
      showToast(`Subtitle timing: ${total >= 0 ? "+" : ""}${total} ms`);
      reportStatusToBackground();
      sendResponse({ ok: true, localOffsetMs: perVideoOffsetMs });
      return true;
    }

    if (msg.type === "DG_QUERY_TAB_STATE") {
      sendResponse({
        ok: true,
        videoId: currentVideoId,
        isItalian: isItalianConfirmed,
        statusLabel,
        trackLabel: activeTrackLabel,
        localOffsetMs: perVideoOffsetMs,
        sentenceCount: sentences.length,
      });
      return true;
    }
    return false;
  });

  // Quick hotkeys: '[' / ']' nudge timing by +/-50ms, Alt+R reshuffles words
  window.addEventListener("keydown", (ev) => {
    if (!isItalianConfirmed || !settings.enabled) return;
    const t = ev.target;
    if (
      t &&
      (t.tagName === "INPUT" ||
        t.tagName === "TEXTAREA" ||
        t.isContentEditable)
    ) {
      return;
    }
    if (!ev.ctrlKey && !ev.metaKey && !ev.altKey && ev.key === "[") {
      ev.preventDefault();
      perVideoOffsetMs = Math.max(-5000, perVideoOffsetMs - 50);
      lastRenderedKey = "";
      renderCurrentCue();
      const total = (settings.timing_offset_ms || 0) + perVideoOffsetMs;
      showToast(`Subtitle timing: ${total >= 0 ? "+" : ""}${total} ms`);
      reportStatusToBackground();
    } else if (!ev.ctrlKey && !ev.metaKey && !ev.altKey && ev.key === "]") {
      ev.preventDefault();
      perVideoOffsetMs = Math.min(5000, perVideoOffsetMs + 50);
      lastRenderedKey = "";
      renderCurrentCue();
      const total = (settings.timing_offset_ms || 0) + perVideoOffsetMs;
      showToast(`Subtitle timing: ${total >= 0 ? "+" : ""}${total} ms`);
      reportStatusToBackground();
    } else if (ev.altKey && !ev.ctrlKey && !ev.metaKey && (ev.key === "r" || ev.key === "R")) {
      ev.preventDefault();
      api.runtime.sendMessage({ type: "DG_RESHUFFLE" }, () => {
        showToast("Reshuffled glossed words");
      });
    }
  });

  // Observe YouTube SPA navigations & URL changes
  window.addEventListener("yt-navigate-finish", handleNavigation);
  window.addEventListener("popstate", handleNavigation);
  setInterval(handleNavigation, 1200);
  handleNavigation();
})();
