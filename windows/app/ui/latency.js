// SPDX-License-Identifier: GPL-3.0-only
// Latency as the panel shows it (a port of the macOS sender's `LatencyFrames` and `SessionModel.addLatency`):
// frames of a 60 Hz display (1 frame = 16.667 ms, rounded to 0.1), kept as the lowest of the per-second end-to-end
// medians of the last 10 s, and kept while the screen is static (no new median arrives).
(function (root) {
  const FRAME_MS = 1000 / 60;
  const WINDOW_MS = 10000;
  const frames = (ms) => Math.round((ms / FRAME_MS) * 10) / 10;
  // "2 frames", "2,4 frames" (decimal separator of the locale), "1 frame".
  function text(ms, locale) {
    const f = frames(ms);
    const n = new Intl.NumberFormat(locale, { minimumFractionDigits: 0, maximumFractionDigits: 1 }).format(f);
    return n + ' ' + (f === 1 ? 'frame' : 'frames');
  }
  // One per-second median in (ms; null or NaN when nothing was measured: ignored), the rolling minimum out.
  class Rolling {
    constructor() { this.win = []; this.last = null; }
    add(ms, now) {
      if (typeof ms !== 'number' || !isFinite(ms)) return this.last;
      this.win.push({ t: now, ms });
      this.win = this.win.filter((e) => now - e.t <= WINDOW_MS);
      this.last = Math.min(...this.win.map((e) => e.ms));
      return this.last;
    }
    reset() { this.win = []; this.last = null; }
  }
  const api = { FRAME_MS, WINDOW_MS, frames, text, Rolling };
  if (typeof module !== 'undefined' && module.exports) module.exports = api; else root.P5KLatency = api;
})(typeof window !== 'undefined' ? window : globalThis);
