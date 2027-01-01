# Desktop Guardian — Italian Learning Subtitles Extension

Lightweight cross-browser WebExtension (Manifest V3) providing custom YouTube Italian learning subtitles with **1 deterministic random English-glossed word per sentence**, backed 100% locally by `guard-service.exe` over Windows Native Messaging (zero open TCP ports).

## Builds

- **`extension/chromium/`**: Manifest V3 build for **Vivaldi, Google Chrome, Microsoft Edge, and Brave**. Embeds a deterministic public key so the extension ID is always `fcbpmnpdhcfphpnmhimeflbccoagfhjj`, matching `native-host-chromium.json` immediately on load.
- **`extension/firefox/`**: WebExtension build for **Mozilla Firefox** (`gecko.id = italian-subtitles@desktopguardian.local`).

## One-Time Load (Windows 11 Consumer Browsers)

Desktop Guardian automatically registers the Native Messaging Host (`com.desktopguardian.subtitles`) for all installed browsers via `scripts/install.ps1`, `guard-gui.exe` (**Italian Subtitles** page), or `guard-client.exe subtitles install-ext`.

Because consumer non-domain-joined Windows 11 builds of Chromium browsers block silent off-store `.crx` installations:

1. Open **Desktop Guardian** (`guard-gui.exe`) → **Italian Subtitles** → click **Install / Repair Native Host**.
2. Click **Copy Extension Path** and **Open Extensions Page** for your browser (e.g. `vivaldi://extensions`).
3. Enable **Developer mode** → click **Load unpacked** → paste the copied `extension\chromium` path.
4. Open any Italian YouTube video — Desktop Guardian verifies the live Native Messaging handshake automatically.

## Hotkeys on Italian YouTube Videos

- `[` — Nudge timing `-50 ms` for the current video
- `]` — Nudge timing `+50 ms` for the current video
- `Alt+R` — Reshuffle glossed words (increments `session_seed`)
