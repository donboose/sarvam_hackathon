// Drives Mastra's two Sarvam parts through their public APIs: the SarvamVoice class for speech
// and an Agent with a "sarvam/<model>" model string for chat.
//
// Both use the fixed address https://api.sarvam.ai, so it is redirected from outside, for that
// host only, by wrapping global fetch. Neither package is edited.
import { createReadStream, writeSync } from "node:fs";
import { buffer, text as readText } from "node:stream/consumers";

const start = Date.now();
const emit = (event, fields = {}) =>
  writeSync(3, JSON.stringify({ ms: Date.now() - start, event, ...fields }) + "\n");

const input = JSON.parse(await readText(process.stdin));
const { check, variant } = input;

const realFetch = globalThis.fetch;
globalThis.fetch = (url, options) => {
  const address = String(url.url ?? url);
  if (!address.startsWith("https://api.sarvam.ai")) return realFetch(url, options);
  const redirected = address.replace("https://api.sarvam.ai", input.http);
  return realFetch(url instanceof Request ? new Request(redirected, url) : redirected, options);
};
process.env.SARVAM_API_KEY = "test-key";
process.env.MASTRA_TELEMETRY_DISABLED = "1";

const { SarvamVoice } = await import("@mastra/voice-sarvam");

const TEXT = { "hi-IN": "नमस्ते, आप कैसे हैं?", "od-IN": "ନମସ୍କାର, ଆପଣ କେମିତି ଅଛନ୍ତି?" };
const code = input.language === "auto" ? "unknown" : input.language;

// listen() returns only the text, so no confidence or language can be reported.
async function listen(clip, options) {
  const text = await new SarvamVoice().listen(createReadStream(input.audio[clip]), options);
  emit("transcript", { text, final: true });
}

async function speak(language, options) {
  const voice = new SarvamVoice(options);
  const audio = await buffer(await voice.speak(TEXT[language]));
  const data = audio.subarray(audio.indexOf("data") + 8);
  let peak = 0;
  for (let at = 0; at + 1 < data.length; at += 2) peak = Math.max(peak, Math.abs(data.readInt16LE(at)));
  emit("audio", { bytes: audio.length, peak });
}

const speech = (language) => ({ speechModel: { model: "bulbul:v3", language, apiKey: "test-key" } });

async function chat(model) {
  const { Agent } = await import("@mastra/core/agent");
  const agent = new Agent({
    id: "adapter",
    name: "adapter",
    instructions: "Answer in one word.",
    model: `sarvam/${model}`,
  });
  const result = await agent.generate("Reply with one word: namaste", {
    abortSignal: AbortSignal.timeout(input.timeout_ms - 2000),
  });
  if (result.error) throw result.error;
  emit("reply", { text: result.text });
}

const checks = {
  // No model is named anywhere: SarvamVoice() as constructed, and only the input it needs.
  defaults: () => (variant === "tts" ? speak("hi-IN") : listen("hi")),
  errors: () => {
    if (variant === "chat") return chat("sarvam-105b");
    if (variant === "tts-rest") return speak("hi-IN", speech("hi-IN"));
    return listen("hi", { languageCode: code });
  },
  confidence: () => listen(input.language === "auto" ? "ta" : "hi", { languageCode: code }),
  odia: () => (variant === "tts" ? speak("od-IN", speech("od-IN")) : listen("od", { languageCode: "od-IN" })),
  models: () => chat(variant ?? "sarvam-105b"),
};

emit("started");
if (check === "keyterms")
  emit("unsupported", { reason: "listen() sends only the file, model, language code and mode; it has no keyterms option." });
else if (!checks[check]) emit("unsupported", { reason: `Unknown check: ${check}` });
else {
  try {
    await checks[check]();
  } catch (error) {
    emit("error", { message: String(error?.message ?? error) });
  }
}
emit("done");
process.exit(0);
