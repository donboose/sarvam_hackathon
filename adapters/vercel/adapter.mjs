// Drives sarvam-ai-sdk through the AI SDK's public functions. The provider's baseURL
// option points it at the fake server.
import { readFile } from "node:fs/promises";
import { text as readText } from "node:stream/consumers";
import { generateSpeech, generateText, transcribe } from "ai";
import { createSarvam } from "sarvam-ai-sdk";

const start = Date.now();
const emit = (event, fields = {}) =>
  process.stdout.write(JSON.stringify({ ms: Date.now() - start, event, ...fields }) + "\n");
console.log = console.info = console.warn = console.error;

const input = JSON.parse(await readText(process.stdin));
const { check, variant } = input;
const sarvam = createSarvam({ baseURL: input.http, apiKey: "test-key" });
const signal = AbortSignal.timeout(input.timeout_ms);
const TEXT = { "hi-IN": "नमस्ते", "od-IN": "ନମସ୍କାର" };

async function stt(language, clip, settings) {
  const result = await transcribe({
    model: sarvam.transcription("saaras:v4", language, settings),
    audio: await readFile(input.audio[clip]),
    abortSignal: signal,
  });
  emit("transcript", { text: result.text, final: true });
}

async function tts(language) {
  const result = await generateSpeech({
    model: sarvam.speech("bulbul:v4-flash", language),
    text: TEXT[language],
    abortSignal: signal,
  });
  emit("audio", { bytes: result.audio.uint8Array.length, text: TEXT[language] });
}

async function chat(model) {
  const result = await generateText({
    model: sarvam(model),
    prompt: "Reply with one word: namaste",
    abortSignal: signal,
  });
  emit("reply", { text: result.text });
}

function unsupported() {
  if (variant === "realtime" || variant === "legacy")
    return "The package has no streaming speech-to-text.";
}

const checks = {
  errors: () => {
    if (variant === "chat") return chat("sarvam-105b");
    if (variant === "tts" || variant === "tts-rest") return tts("hi-IN");
    return stt("hi-IN", "hi");
  },
  // The result has no confidence field. Sarvam's language_probability stays in providerMetadata.
  confidence: () => stt("unknown", "hi"),
  keyterms: () => stt("hi-IN", "hi", { keyterms: ["Vikas", "Sarvam"] }),
  odia: () => (variant === "tts" ? tts("od-IN") : stt("od-IN", "od")),
  models: () => chat(variant ?? "sarvam-105b"),
};

emit("started");
const reason = unsupported();
if (reason) emit("unsupported", { reason });
else if (!checks[check]) emit("unsupported", { reason: `Unknown check: ${check}` });
else {
  try {
    await checks[check]();
  } catch (error) {
    emit("error", { message: String(error?.message ?? error) });
  }
}
emit("done");
