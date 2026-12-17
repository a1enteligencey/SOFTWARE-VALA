import assert from "node:assert/strict";
import test from "node:test";
import {
  audioEnergyAt,
  portraitExpressionFor,
  portraitMovementAt,
  randomBlinkDelay,
  rhubarbShapeAt,
} from "./avatar-motion.js";

test("Rhubarb cues use half-open timing and close the mouth in gaps", () => {
  const cues = [
    { start: 0, end: 0.12, value: "B" },
    { start: 0.12, end: 0.3, value: "D" },
  ];

  assert.equal(rhubarbShapeAt(cues, 0), "B");
  assert.equal(rhubarbShapeAt(cues, 0.12), "D");
  assert.equal(rhubarbShapeAt(cues, 0.3), "X");
  assert.equal(rhubarbShapeAt(cues, -0.01), "X");
  assert.equal(rhubarbShapeAt([{ start: 0, end: 1, value: "bad" }], 0.5), "X");
});

test("audio energy follows the real PCM window and stays silent out of range", () => {
  const samples = Float32Array.from([0, 0, 0.5, -0.5, 0, 0]);
  const buffer = {
    sampleRate: 10,
    length: samples.length,
    getChannelData: () => samples,
  };

  assert.ok(audioEnergyAt(buffer, 0.3, 0.2) > 0.4);
  assert.equal(audioEnergyAt(buffer, 0.8), 0);
  assert.equal(audioEnergyAt(buffer, -1), 0);
});

test("speaking motion reaches visible non-repeating head movement", () => {
  const samples = Array.from({ length: 60 }, (_, index) =>
    portraitMovementAt(index * 0.1, 0.6, 0.7, "speaking"),
  );

  for (const motion of samples) {
    assert.ok(Math.abs(motion.headY) <= 5.8);
    assert.ok(Math.abs(motion.headTilt) <= 4.9);
  }
  assert.ok(samples.some(({ headY }) => Math.abs(headY) >= 4));
  assert.ok(samples.some(({ headTilt }) => Math.abs(headTilt) >= 3));
  assert.ok(Math.abs(samples[3].headY) >= 4);
  assert.ok(Math.abs(samples[3].headTilt) >= 3);
  assert.ok(Math.abs(samples[13].headTilt) >= 3);
  assert.notDeepEqual(samples[2], samples[9]);
});

test("listening, thinking, and idle use distinct state-driven motion", () => {
  const listening = portraitMovementAt(1.7, 0, 0.3, "listening");
  const thinking = portraitMovementAt(1.7, 0, 0.3, "thinking");
  const idleStart = portraitMovementAt(0, 0, 0, "idle");
  const idlePeak = portraitMovementAt(2.1, 0, 0, "idle");

  assert.ok(Math.abs(listening.headY) <= 2.8);
  assert.ok(Math.abs(listening.headTilt) <= 1.8);
  assert.ok(thinking.gazeX >= 0.9 && thinking.gazeX <= 2.1);
  assert.ok(Math.abs(thinking.headTilt) >= 1.1);
  assert.equal(idleStart.scale, 1);
  assert.ok(idlePeak.scale >= 1.019 && idlePeak.scale <= 1.02);
});

test("expression follows the interaction state and supportive context", () => {
  assert.equal(portraitExpressionFor("Idle"), "neutral");
  assert.equal(portraitExpressionFor("Thinking"), "thinking");
  assert.equal(portraitExpressionFor("Listening"), "listening");
  assert.equal(portraitExpressionFor("Speaking", "Tell me about the launch."), "speaking");
  assert.equal(portraitExpressionFor("Speaking", "I feel stressed and low."), "happy-concerned");
});

test("blink timing is randomized within state-specific limits", () => {
  let samples = 0;
  assert.equal(
    randomBlinkDelay("idle", () => {
      samples += 1;
      return 0.5;
    }),
    4000,
  );
  assert.equal(samples, 1);
  assert.equal(randomBlinkDelay("idle", () => 0), 2000);
  assert.ok(randomBlinkDelay("idle", () => 0.999) < 6000);
  assert.equal(randomBlinkDelay("thinking", () => 0), 4000);
  assert.ok(randomBlinkDelay("thinking", () => 0.999) < 6000);
});
