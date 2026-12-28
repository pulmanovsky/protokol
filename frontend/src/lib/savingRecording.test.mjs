// Run: node --experimental-strip-types src/lib/savingRecording.test.mjs
import assert from 'node:assert/strict';
import { lastRecordingSaved, pageOpened, savingBegins, savingEnds, savingInProgress, startWaits } from './savingRecording.ts';

// Nothing is being saved: the start goes on at once
await lastRecordingSaved();
assert.equal(startWaits(), false);

// A start pressed during the save waits for its end, and the save knows of it
savingBegins();
let started = false;
const start = lastRecordingSaved().then(() => {
  started = true;
});
await new Promise((r) => setTimeout(r, 20));
assert.deepEqual([started, startWaits(), savingInProgress()], [false, true, true]);
savingEnds();
await start;
assert.deepEqual([started, startWaits(), savingInProgress()], [true, false, false]);

// A save that hangs holds the start only for so long
savingBegins();
await lastRecordingSaved(20);
assert.equal(startWaits(), false);
savingEnds();

// The saved recording's page: waited for until it is open, and not for ever
let path = '/';
setTimeout(() => {
  path = '/meeting-details';
}, 60);
assert.equal(await pageOpened(() => path === '/meeting-details'), true);
assert.equal(await pageOpened(() => path === '/', 60), false);

// A start pressed while that page is opening waits for it too, so it can
// bring the window back to the recording
path = '/';
savingBegins();
const order = [];
const opening = pageOpened(() => path === '/meeting-details').then(() => {
  order.push('page');
  savingEnds();
});
const next = lastRecordingSaved().then(() => order.push('start'));
setTimeout(() => {
  path = '/meeting-details';
}, 60);
await Promise.all([opening, next]);
assert.deepEqual(order, ['page', 'start']);

console.log('savingRecording: ok');
