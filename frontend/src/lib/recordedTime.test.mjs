// Run: node --experimental-strip-types src/lib/recordedTime.test.mjs
import assert from 'node:assert/strict';
import { recordedTime, shortTime } from './recordedTime.ts';

assert.deepEqual(recordedTime(0), { value: '0', unit: 'годин' });
assert.deepEqual(recordedTime(NaN), { value: '0', unit: 'годин' });
assert.deepEqual(recordedTime(10), { value: '1', unit: 'хвилина' });
assert.deepEqual(recordedTime(3 * 60), { value: '3', unit: 'хвилини' });
assert.deepEqual(recordedTime(11 * 60), { value: '11', unit: 'хвилин' });
assert.deepEqual(recordedTime(21 * 60), { value: '21', unit: 'хвилина' });
assert.deepEqual(recordedTime(45 * 60), { value: '45', unit: 'хвилин' });
assert.deepEqual(recordedTime(59 * 60 + 50), { value: '1,0', unit: 'години' });
assert.deepEqual(recordedTime(7.7 * 3600), { value: '7,7', unit: 'години' });
assert.equal(shortTime(0), '0');
assert.equal(shortTime(45 * 60), '45 хв');
assert.equal(shortTime(6.1 * 3600), '6,1 год');
console.log('recordedTime: ok');
