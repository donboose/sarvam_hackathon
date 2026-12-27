// Drives the LiveKit Agents Sarvam plugin through its public STT and TTS classes.
//
// The STT class has no base URL option: its REST and socket addresses are constants. They are
// redirected from outside, for api.sarvam.ai only, by wrapping global fetch (REST) and
// https.request (which the ws library calls for wss). The package itself is not edited.
// The TTS class takes its normal baseURL option.
import { readFileSync, writeSync } from "node:fs";
import http from "node:http";
import https from "node:https";
import { text as readText } from "node:stream/consumers";
import { initializeLogger, stt as agentsStt } from "@livekit/agents";
import { STT, TTS } from "@livekit/agents-plugin-sarvam";
import { AudioFrame } from "@livekit/rtc-node";

const start = Date.now();
const emit = (event, fields = {}) =>
  writeSync(3, JSON.stringify({ ms: Date.now() - start, event, ...fields }) + "\n");
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const input = JSON.parse(await readText(process.stdin));
const { check, variant } = input;
const deadline = start + input.timeout_ms - 1000;
const base = new URL(input.http);

const realFetch = globalThis.fetch;
globalThis.fetch = (url, options) =>
  realFetch(String(url).replace("https://api.sarvam.ai", input.http), options);
const realRequest = https.request;
https.request = (options, ...rest) => {
  if (options?.host !== "api.sarvam.ai") return realRequest(options, ...rest);
  const { createConnection, defaultPort, protocol, agent, ...kept } = options;
  return http.request(
    { ...kept, host: base.hostname, port: base.port, path: base.pathname + options.path },
    ...rest,
  );
};

initializeLogger({ pretty: false, level: "warn" });
process.on("unhandledRejection", (error) => emit("error", { message: String(error?.message ?? error) }));

const apiKey = "test-key";
const TEXT = { "hi-IN": "नमस्ते, आप कैसे हैं?", "od-IN": "ନମସ୍କାର, ଆପଣ କେମିତି ଅଛନ୍ତି?" };
const LONG = "यह एक लंबा वाक्य है जिसे बीच में रोका जाएगा ताकि पता चले कि पुराना ऑडियो बाद में बजता है या नहीं";
const code = input.language === "auto" ? "unknown" : input.language;

function failed(error) {
  emit("error", { message: String(error?.message ?? error) });
}

function clip(name) {
  const wav = readFileSync(input.audio[name]);
  const data = wav.subarray(wav.indexOf("data") + 8);
  return new Int16Array(data.buffer.slice(data.byteOffset, data.byteOffset + data.byteLength));
}

/** 100 ms frames of the clip followed by a second of silence. */
function frames(name) {
  const samples = clip(name);
  const all = new Int16Array(samples.length + 16000);
  all.set(samples);
  const out = [];
  for (let at = 0; at < all.length; at += 1600) {
    const part = all.slice(at, at + 1600);
    out.push(new AudioFrame(part, 16000, 1, part.length));
  }
  return out;
}

function transcript(event) {
  const [best] = event.alternatives;
  emit("transcript", { text: best.text, final: true, confidence: best.confidence, language: best.language });
}

/** Feeds audio at speaking speed, as a microphone would, until enough transcripts or errors. */
async function listen(options, { name, repeat = false, wanted = 1 }) {
  const stt = new STT({ apiKey, ...options });
  let finals = 0;
  let stopped = false;
  stt.on("error", (event) => {
    failed(event.error);
    if (!event.recoverable) stopped = true;
  });
  const stream = stt.stream();
  const reading = (async () => {
    for await (const event of stream) {
      if (event.type !== agentsStt.SpeechEventType.FINAL_TRANSCRIPT) continue;
      transcript(event);
      if (++finals >= wanted) stopped = true;
    }
    emit("closed");
    stopped = true;
  })().catch(failed);
  const audio = frames(name);
  do {
    for (const frame of audio) {
      if (stopped || Date.now() > deadline) break;
      stream.pushFrame(frame);
      await sleep(100);
    }
  } while (repeat && !stopped && Date.now() < deadline);
  while (!stopped && Date.now() < deadline) await sleep(50);
}

async function recognize(options, name) {
  const stt = new STT({ apiKey, ...options });
  stt.on("error", () => {}); // the same error is thrown below
  const samples = clip(name);
  transcript(await stt.recognize(new AudioFrame(samples, 16000, 1, samples.length)));
}

function describe(frame) {
  let peak = 0;
  for (const sample of frame.data) peak = Math.max(peak, Math.abs(sample));
  return { bytes: frame.data.byteLength, peak };
}

function create(options) {
  const tts = new TTS({ apiKey, baseURL: input.http, ...options });
  tts.on("error", (event) => failed(event.error));
  return tts;
}

// The default model is rejected by Sarvam, which would hide what the other checks look at, so
// they name the newer model. Only the defaults check leaves it unset.
const voice = (options) => create({ model: "bulbul:v3", ...options });

/** Reads a synthesis to its end and reports the audio as one event. */
async function play(stream) {
  let bytes = 0;
  let peak = 0;
  for await (const item of stream) {
    if (typeof item === "symbol") break;
    const part = describe(item.frame);
    bytes += part.bytes;
    peak = Math.max(peak, part.peak);
  }
  if (bytes) emit("audio", { bytes, peak });
}

function say(tts, text) {
  const stream = tts.stream();
  stream.pushText(text);
  stream.endInput();
  return play(stream);
}

async function interrupt() {
  const tts = voice({ targetLanguageCode: "hi-IN" });
  const stream = tts.stream();
  stream.pushText(LONG);
  stream.endInput();
  let interrupted = false;
  let count = 0;
  const reading = (async () => {
    for await (const item of stream) {
      if (typeof item === "symbol") break;
      emit("audio", describe(item.frame));
      if (++count === 5 && !interrupted) {
        interrupted = true;
        stream.close(); // what the framework does when the user interrupts
        emit("interrupted");
      }
    }
  })();
  await Promise.race([reading, sleep(8000)]);
  await sleep(1500);
  await say(tts, TEXT["hi-IN"]);
}

const NO_KEYTERMS = "Neither the STT options nor the request builder has a keyterms field.";

const language = { languageCode: code };
const checks = {
  defaults: () =>
    variant === "tts"
      ? say(create(input.language === "auto" ? {} : { targetLanguageCode: input.language }), TEXT["hi-IN"])
      : listen(input.language === "auto" ? {} : language, { name: "hi" }),
  reconnect: async () => {
    if (variant !== "tts") return listen(language, { name: "hi", repeat: true, wanted: 2 });
    const tts = voice({ targetLanguageCode: "hi-IN" });
    await say(tts, LONG);
    await say(tts, TEXT["hi-IN"]);
  },
  errors: () => {
    if (variant === "tts") return say(voice({ targetLanguageCode: "hi-IN" }), TEXT["hi-IN"]);
    if (variant === "tts-rest") return play(voice({ targetLanguageCode: "hi-IN" }).synthesize(TEXT["hi-IN"]));
    if (variant === "stt-rest") return recognize(language, "hi");
    return listen(language, { name: "hi", repeat: true });
  },
  confidence: () => {
    const name = input.language === "auto" ? "ta" : "hi";
    return variant === "stt-rest" ? recognize(language, name) : listen(language, { name });
  },
  odia: () => {
    if (variant === "tts") return say(voice({ targetLanguageCode: "od-IN" }), TEXT["od-IN"]);
    if (variant === "stt-rest") return recognize({ languageCode: "od-IN" }, "od");
    return listen({ languageCode: "od-IN" }, { name: "od" });
  },
  interruption: interrupt,
};

emit("started");
if (check === "keyterms") emit("unsupported", { reason: NO_KEYTERMS });
else if (!checks[check]) emit("unsupported", { reason: `Unknown check: ${check}` });
else {
  const work = Promise.resolve().then(checks[check]).catch(failed);
  await Promise.race([work, sleep(Math.max(0, deadline + 500 - Date.now()))]);
}
emit("done");
process.exit(0);
