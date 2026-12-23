// SPDX-License-Identifier: GPL-3.0-only
// Run: node windows/app/ui/latency.test.js (the cases of the macOS sender's LatencyFramesTests, plus the rolling minimum).
const assert = require('assert');
const L = require('./latency.js');
assert.strictEqual(L.frames(33.333), 2.0);
assert.strictEqual(L.frames(40), 2.4);
assert.strictEqual(L.frames(16.667), 1.0);
assert.strictEqual(L.text(33.3, 'en-US'), '2 frames');
assert.strictEqual(L.text(40, 'de-DE'), '2,4 frames');
assert.strictEqual(L.text(16.7, 'en-US'), '1 frame');
const r = new L.Rolling();
assert.strictEqual(r.add(40, 0), 40);          // the first value shows at once
assert.strictEqual(r.add(30, 1000), 30);
assert.strictEqual(r.add(50, 2000), 30);
assert.strictEqual(r.add(null, 3000), 30);     // static screen: nothing measured, the figure stays
assert.strictEqual(r.add(NaN, 20000), 30);     // even long after the window
assert.strictEqual(r.add(50, 21500), 50);      // the 30 left the 10 s window once a new value arrives
r.reset(); assert.strictEqual(r.last, null);
console.log('latency: 13 checks ok');
