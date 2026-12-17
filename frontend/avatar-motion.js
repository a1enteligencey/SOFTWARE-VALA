const VALID_SHAPES = new Set(["A", "B", "C", "D", "E", "F", "X"]);
const MOUTH_OPENNESS = Object.freeze({
  A: 0.02,
  B: 0.1,
  C: 0.68,
  D: 1,
  E: 0.5,
  F: 0.16,
  X: 0,
});
const stages = new WeakSet();
const blinkTimers = new WeakMap();
const blinkCloseTimers = new WeakMap();
let audioContext;
let activeSpeech;

const clamp = (value, min, max) => Math.min(max, Math.max(min, value));
const prefersReducedMotion = () =>
  window.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches === true;

function motionState(state) {
  const value = String(state ?? "").trim().toLowerCase();
  if (value.includes("listen")) return "listening";
  if (value.includes("think") || value.includes("reply") || value.includes("prepar") || value === "working") {
    return "thinking";
  }
  if (value.includes("speak")) return "speaking";
  return "idle";
}

function randomValue(seed, step) {
  const value = Math.sin((seed + 1) * 127.1 + (step + 1) * 311.7) * 43758.5453;
  return (value - Math.floor(value)) * 2 - 1;
}

function smoothNoise(time, seed, intervalSeconds) {
  const position = time / intervalSeconds;
  const step = Math.floor(position);
  const progress = position - step;
  const eased = progress * progress * (3 - 2 * progress);
  const start = randomValue(seed, step);
  const end = randomValue(seed, step + 1);
  return start + (end - start) * eased;
}

function emotionalContext(context) {
  return /\b(stress(?:ed|ful)?|low|sad|worried|anxious|tired|overwhelmed|upset|thak(?:an)?|pareshan|udaas|tanav)\b/i.test(
    String(context ?? ""),
  );
}

export function portraitExpressionFor(state, context = "") {
  const current = motionState(state);
  if (current === "speaking" && emotionalContext(context)) return "happy-concerned";
  return current === "idle" ? "neutral" : current;
}

export function randomBlinkDelay(state, random = Math.random) {
  const current = motionState(state);
  const minimum = current === "thinking" ? 4000 : 2000;
  const value = random();
  const sample = clamp(Number.isFinite(value) ? value : 0.5, 0, 0.999999);
  return minimum + sample * (6000 - minimum);
}

export function rhubarbShapeAt(cues, elapsedSeconds) {
  if (!Array.isArray(cues) || !Number.isFinite(elapsedSeconds) || elapsedSeconds < 0) {
    return "X";
  }
  const cue = cues.find(
    (item) =>
      Number.isFinite(item?.start) &&
      Number.isFinite(item?.end) &&
      item.start <= elapsedSeconds &&
      elapsedSeconds < item.end,
  );
  return cue && VALID_SHAPES.has(cue.value) ? cue.value : "X";
}

export function audioEnergyAt(buffer, elapsedSeconds, windowSeconds = 0.02) {
  if (
    !buffer ||
    !Number.isFinite(elapsedSeconds) ||
    elapsedSeconds < 0 ||
    !Number.isFinite(windowSeconds) ||
    windowSeconds <= 0
  ) {
    return 0;
  }
  const samples = buffer.getChannelData(0);
  const center = Math.min(samples.length - 1, Math.floor(elapsedSeconds * buffer.sampleRate));
  const halfWindow = Math.max(1, Math.floor((windowSeconds * buffer.sampleRate) / 2));
  const start = Math.max(0, center - halfWindow);
  const end = Math.min(samples.length, center + halfWindow);
  if (end <= start) return 0;
  let sum = 0;
  for (let index = start; index < end; index += 1) {
    sum += samples[index] * samples[index];
  }
  return Math.sqrt(sum / (end - start));
}

export function portraitMovementAt(elapsedSeconds, energy, phase, state = "speaking") {
  const time = Number.isFinite(elapsedSeconds) ? Math.max(0, elapsedSeconds) : 0;
  const volume = Number.isFinite(energy) ? clamp(energy, 0, 1) : 0;
  const offset = Number.isFinite(phase) ? phase : 0;
  const current = motionState(state);

  if (current === "speaking") {
    const audioDrive = clamp(volume * 4, 0, 1);
    const headDrift = smoothNoise(time, offset + 17, 0.82);
    const tiltDrift = smoothNoise(time, offset + 47, 1.13);
    const onsetHeadDirection = Math.sign(smoothNoise(0, offset + 17, 0.82)) || 1;
    const onsetTiltDirection = Math.sign(smoothNoise(0, offset + 47, 1.13)) || 1;
    const onset = Math.exp(-time / 4.5);
    const syllableNod = smoothNoise(time, offset + 81, 0.34) * (1.4 + audioDrive * 1.5);
    return {
      headY: clamp(
        onsetHeadDirection * 4.8 * onset + headDrift * 0.9 + syllableNod,
        -5.8,
        5.8,
      ),
      headTilt: clamp(
        onsetTiltDirection * 4.3 * onset +
          tiltDrift * 0.7 +
          smoothNoise(time, offset + 93, 0.51) * 0.65,
        -4.9,
        4.9,
      ),
      gazeX: smoothNoise(time, offset + 119, 1.7) * 0.65,
      scale: 1,
    };
  }

  if (current === "listening") {
    return {
      headY: smoothNoise(time, offset + 21, 0.95) * 2.8,
      headTilt: smoothNoise(time, offset + 42, 1.2) * 1.8,
      gazeX: smoothNoise(time, offset + 68, 1.6) * 0.8,
      scale: 1 + (smoothNoise(time, offset + 88, 2.2) + 1) * 0.001,
    };
  }

  if (current === "thinking") {
    return {
      headY: smoothNoise(time, offset + 31, 1.8) * 1.2,
      headTilt: -1.6 + smoothNoise(time, offset + 51, 2.1) * 0.5,
      gazeX: 1.5 + smoothNoise(time, offset + 73, 1.9) * 0.6,
      scale: 1.004,
    };
  }

  const breathPhase = ((time + offset) % 4.2) / 4.2;
  const breath = (1 - Math.cos(breathPhase * Math.PI * 2)) / 2;
  return {
    headY: smoothNoise(time, offset + 63, 2.7) * 0.45,
    headTilt: smoothNoise(time, offset + 83, 3.1) * 0.65,
    gazeX: smoothNoise(time, offset + 101, 3.3) * 0.4,
    scale: 1 + breath * 0.02,
  };
}

function getAudioContext() {
  if (audioContext?.state === "closed") audioContext = undefined;
  if (!audioContext) {
    const AudioContextConstructor =
      window.AudioContext ?? window.webkitAudioContext;
    if (!AudioContextConstructor) {
      throw new Error("Web Audio is not supported in this browser.");
    }
    audioContext = new AudioContextConstructor();
  }
  return audioContext;
}

function activeStage() {
  const stage =
    document.querySelector(
      ".development-workspace .ayra-avatar-stage:not(.agent-avatar-stage)",
    ) ??
    document.querySelector(
      ".shared-ayra-panel .ayra-avatar-stage:not(.agent-avatar-stage)",
    ) ??
    document.querySelector(".ayra-avatar-stage:not(.agent-avatar-stage)");
  if (!stage) throw new Error("AYRA's original portrait is not present.");
  return stage;
}

function resetStage(stage) {
  stage.dataset.mouthShape = "X";
  stage.dataset.mouthOpen = "0";
  stage.dataset.speaking = "false";
  stage.dataset.blinkOpacity = "0";
  stage.dataset.expressionContext = "";
  stage.dataset.expression = "neutral";
  const scene = stage.querySelector(".ayra-avatar-scene");
  if (scene) {
    scene.style.removeProperty("transform");
    scene.style.removeProperty("--ayra-head-y");
    scene.style.removeProperty("--ayra-head-tilt");
    scene.style.removeProperty("--ayra-gaze-x");
    scene.style.removeProperty("--ayra-scale");
  }
}

function captureMotion(stage) {
  const scene = stage.querySelector(".ayra-avatar-scene");
  const number = (value) => Number.parseFloat(value) || 0;
  return {
    portrait: stage.querySelector("img.ayra-avatar-video")?.getAttribute("src"),
    state: stage.dataset.state ?? "idle",
    expression: stage.dataset.expression ?? "neutral",
    speaking: stage.dataset.speaking === "true",
    mouthShape: stage.dataset.mouthShape ?? "X",
    mouthOpen: Number(stage.dataset.mouthOpen ?? 0),
    blink: stage.classList.contains("is-blinking") ? 1 : 0,
    blinkOpacity: number(stage.dataset.blinkOpacity),
    headY: number(scene?.style.getPropertyValue("--ayra-head-y")),
    headTilt: number(scene?.style.getPropertyValue("--ayra-head-tilt")),
    gazeX: number(scene?.style.getPropertyValue("--ayra-gaze-x")),
    scale: number(scene?.style.getPropertyValue("--ayra-scale")) || 1,
  };
}

function clearBlink(stage) {
  const timer = blinkTimers.get(stage);
  if (timer !== undefined) window.clearTimeout(timer);
  blinkTimers.delete(stage);
  const closeTimer = blinkCloseTimers.get(stage);
  if (closeTimer !== undefined) window.clearTimeout(closeTimer);
  blinkCloseTimers.delete(stage);
  stage.classList.remove("is-blinking");
  stage.dataset.blinkOpacity = "0";
}

function applyMovement(scene, motion) {
  const headY = motion.headY.toFixed(2);
  const headTilt = motion.headTilt.toFixed(2);
  const gazeX = motion.gazeX.toFixed(2);
  const scale = motion.scale.toFixed(4);
  scene.style.setProperty("--ayra-head-y", `${headY}px`);
  scene.style.setProperty("--ayra-head-tilt", `${headTilt}deg`);
  scene.style.setProperty("--ayra-gaze-x", `${gazeX}px`);
  scene.style.setProperty("--ayra-scale", scale);
  scene.style.transform = `translate3d(${gazeX}px, ${headY}px, 0) rotate(${headTilt}deg) scale(${scale})`;
}

function blinkOnce(stage, done) {
  if (!stage.isConnected) return;
  stage.classList.add("is-blinking");
  stage.dataset.blinkOpacity = "0.98";
  const timer = window.setTimeout(() => {
    blinkCloseTimers.delete(stage);
    stage.classList.remove("is-blinking");
    stage.dataset.blinkOpacity = "0";
    if (stage.isConnected && !document.hidden && !prefersReducedMotion()) done();
  }, 120);
  blinkCloseTimers.set(stage, timer);
}

function scheduleBlink(stage) {
  if (!stage.isConnected) return;
  if (document.hidden || prefersReducedMotion()) {
    clearBlink(stage);
    return;
  }
  if (blinkTimers.has(stage)) return;
  const delay = randomBlinkDelay(stage.dataset.state);
  const timer = window.setTimeout(() => {
    blinkTimers.delete(stage);
    if (!stage.isConnected || document.hidden || prefersReducedMotion()) {
      clearBlink(stage);
      return;
    }
    blinkOnce(stage, () => {
      const nextBlink = () => scheduleBlink(stage);
      if (Math.random() < 0.14 && stage.isConnected) {
        const doubleBlinkTimer = window.setTimeout(() => {
          blinkTimers.delete(stage);
          if (document.hidden || prefersReducedMotion()) {
            clearBlink(stage);
            return;
          }
          blinkOnce(stage, nextBlink);
        }, 180);
        blinkTimers.set(stage, doubleBlinkTimer);
      } else {
        nextBlink();
      }
    });
  }, delay);
  blinkTimers.set(stage, timer);
  stage.dataset.nextBlinkInMs = String(Math.round(delay));
}

function animateRestingStage(stage) {
  const startedAt = window.performance.now();
  const phase = Math.random() * 10000;
  const animate = () => {
    if (!stage.isConnected) return;
    if (stage.dataset.speaking !== "true") {
      const currentState = motionState(stage.dataset.state);
      const elapsed = (window.performance.now() - startedAt) / 1000;
      const motion = prefersReducedMotion()
        ? { headY: 0, headTilt: 0, gazeX: 0, scale: 1 }
        : portraitMovementAt(elapsed, 0, phase, currentState);
      const scene = stage.querySelector(".ayra-avatar-scene");
      if (scene) applyMovement(scene, motion);
      stage.dataset.expression = portraitExpressionFor(
        stage.dataset.state,
        stage.dataset.expressionContext,
      );
    }
    window.requestAnimationFrame(animate);
  };
  window.requestAnimationFrame(animate);
}

async function resumeAudio() {
  const context = getAudioContext();
  if (context.state !== "running") await context.resume();
  if (context.state !== "running") {
    throw new Error(`Web Audio remained ${context.state} after activation.`);
  }
}

async function speak(audioBytes, cues, contextText = "") {
  if (activeSpeech) throw new Error("AYRA is already speaking.");
  if (
    !ArrayBuffer.isView(audioBytes) ||
    audioBytes.byteLength === 0 ||
    !Array.isArray(cues) ||
    cues.length === 0
  ) {
    throw new Error("Local speech audio or Rhubarb cues are empty.");
  }
  const context = getAudioContext();
  await resumeAudio();
  const encoded = audioBytes.buffer.slice(
    audioBytes.byteOffset,
    audioBytes.byteOffset + audioBytes.byteLength,
  );
  const audio = await context.decodeAudioData(encoded);
  const stage = activeStage();
  const scene = stage.querySelector(".ayra-avatar-scene");
  if (!scene) throw new Error("AYRA's portrait stage is unavailable.");

  const source = context.createBufferSource();
  source.buffer = audio;
  source.connect(context.destination);
  const startedAt = context.currentTime;
  const phase = Math.random() * Math.PI * 2;
  let animationFrame = 0;
  let timeout = 0;
  let settled = false;

  return new Promise((resolve, reject) => {
    const finish = (error) => {
      if (settled) return;
      settled = true;
      window.clearTimeout(timeout);
      window.cancelAnimationFrame(animationFrame);
      source.onended = null;
      source.disconnect();
      activeSpeech = undefined;
      resetStage(stage);
      if (error) reject(error);
      else resolve();
    };

    activeSpeech = { source, finish };
    stage.dataset.speaking = "true";
    stage.dataset.expressionContext = String(contextText);
    stage.dataset.expression = portraitExpressionFor(stage.dataset.state, contextText);
    source.onended = () => finish();
    timeout = window.setTimeout(
      () => finish(new Error("AYRA portrait speech playback did not finish.")),
      Math.ceil(audio.duration * 1000) + 5000,
    );

    const animate = () => {
      if (context.state !== "running") {
        finish(new Error(`Web Audio became ${context.state} during speech.`));
        return;
      }
      const elapsed = Math.max(0, context.currentTime - startedAt);
      const shape = rhubarbShapeAt(cues, elapsed);
      const movement = prefersReducedMotion()
        ? { headY: 0, headTilt: 0, gazeX: 0, scale: 1 }
        : portraitMovementAt(elapsed, audioEnergyAt(audio, elapsed), phase, "speaking");
      stage.dataset.mouthShape = shape;
      stage.dataset.mouthOpen = String(MOUTH_OPENNESS[shape]);
      stage.dataset.expression = portraitExpressionFor("speaking", contextText);
      applyMovement(scene, movement);
      animationFrame = window.requestAnimationFrame(animate);
    };

    try {
      source.start();
      animate();
    } catch (error) {
      finish(error instanceof Error ? error : new Error(String(error)));
    }
  });
}

function registerStage(stage) {
  if (stages.has(stage)) return;
  stages.add(stage);
  stage.classList.add("ayra-motion-controlled");
  stage.dataset.blinkOpacity = "0";
  stage.dataset.expressionContext = "";
  stage.dataset.expression = portraitExpressionFor(stage.dataset.state);
  resetStage(stage);
  if (!prefersReducedMotion()) scheduleBlink(stage);
  animateRestingStage(stage);
}

function start() {
  const register = () =>
    document
      .querySelectorAll(".ayra-avatar-stage:not(.agent-avatar-stage)")
      .forEach(registerStage);
  register();
  const syncBlinkVisibility = () => {
    document
      .querySelectorAll(".ayra-avatar-stage:not(.agent-avatar-stage)")
      .forEach((stage) => {
        if (document.hidden || prefersReducedMotion()) clearBlink(stage);
        else scheduleBlink(stage);
      });
  };
  document.addEventListener("visibilitychange", syncBlinkVisibility);
  window
    .matchMedia?.("(prefers-reduced-motion: reduce)")
    ?.addEventListener?.("change", syncBlinkVisibility);
  new MutationObserver(register).observe(document.documentElement, {
    childList: true,
    subtree: true,
  });
  window.ayraPortraitAvatar = {
    resumeAudio,
    speak,
    motionSnapshot: () => captureMotion(activeStage()),
  };
}

if (typeof document !== "undefined" && typeof window !== "undefined") {
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", start, { once: true });
  } else {
    start();
  }
}
