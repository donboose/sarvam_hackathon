// Drives the sarvamai SDK through its public client. The client's environment option
// points it at the fake server.
const path = require("node:path");
const fs = require("node:fs");
const { createRequire } = require("node:module");
const { text: readText } = require("node:stream/consumers");
const { setTimeout: sleep } = require("node:timers/promises");

const start = Date.now();
const emit = (event, fields = {}) =>
  process.stdout.write(JSON.stringify({ ms: Date.now() - start, event, ...fields }) + "\n");
console.log = console.info = console.warn = console.debug = console.error;

const load = createRequire(path.resolve(process.argv[2], "package.json"));
const { SarvamAIClient } = load("sarvamai");

const TEXT = { "hi-IN": "नमस्ते", "od-IN": "ନମସ୍କାର" };
const KEYTERMS = ["Vikas", "Sarvam"];
// Long enough for a connection to drop while it is being spoken.
const LONG_TEXT = "नमस्ते, आज मौसम बहुत अच्छा है और हम बाज़ार जा रहे हैं। ".repeat(6).trim();
const KEY = "test-key";

async function main() {
  const input = JSON.parse(await readText(process.stdin));
  const { check, variant } = input;
  const deadline = Date.now() + input.timeout_ms - 3000;
  const client = new SarvamAIClient({
    apiSubscriptionKey: KEY,
    environment: { base: input.http, creative: `${input.http}/dubbing`, production: input.ws },
  });
  const requestOptions = { timeoutInSeconds: input.timeout_ms / 1000 };

  async function stt(language, clip, extra = { model: "saaras:v4" }) {
    const reply = await client.speechToText.transcribe(
      { file: fs.createReadStream(input.audio[clip]), language_code: language, ...extra },
      requestOptions,
    );
    emit("transcript", { text: reply.transcript, final: true });
  }

  async function tts(language, extra = { model: "bulbul:v4-flash" }) {
    const reply = await client.textToSpeech.convert(
      { text: TEXT[language], language_code: language, ...extra },
      requestOptions,
    );
    emit("audio", { bytes: Buffer.from(reply.audios[0], "base64").length, text: TEXT[language] });
  }

  async function chat(model) {
    const request = { model, messages: [{ role: "user", content: "Reply with one word: namaste" }] };
    // /v1 is typed for the two Sarvam models only; the others are typed on completionsV2.
    const reply = model.startsWith("sarvam-105b")
      ? await client.chat.completions(request, requestOptions)
      : await client.chat.completionsV2(request, requestOptions);
    emit("reply", { text: reply.choices[0]?.message?.content ?? "" });
  }

  // Streams the clip in real time, over and over, as a live microphone would. It stops at the
  // first transcript. The reconnect check waits for one from after a dropped connection.
  async function listen(kind, language, clip, extra = {}) {
    const wav = fs.readFileSync(input.audio[clip]);
    const pcm = wav.subarray(wav.indexOf("data") + 8);
    const audio = Buffer.concat([pcm, Buffer.alloc(48000)]);
    let finished = false;
    let dropped = false;
    const socket =
      kind === "realtime"
        ? await client.speechToTextRealtimeStreaming.connect({
            language_code: language,
            model: "saaras:v4",
            sample_rate: "16000",
            "Api-Subscription-Key": KEY,
            ...extra,
          })
        : await client.speechToTextStreaming.connect({
            "language-code": language,
            model: "saaras:v4",
            sample_rate: "16000",
            "Api-Subscription-Key": KEY,
            ...extra,
          });
    const transcript = (text) => {
      emit("transcript", { text, final: true });
      if (check !== "reconnect" || dropped) finished = true;
    };
    const fail = (message) => {
      emit("error", { message });
      finished = true;
    };
    socket.on("message", (message) => {
      if (message.event === "transcript.final") transcript(message.text);
      else if (message.event === "error") fail(message.message);
      else if (message.type === "data") transcript(message.data.transcript);
      else if (message.type === "error") fail(message.data.message);
    });
    socket.on("error", (error) => emit("error", { message: error.message }));
    socket.on("close", (event) => {
      dropped = true;
      emit("closed", { code: event.code });
    });

    for (let offset = 0; !finished && Date.now() < deadline; offset = (offset + 3200) % audio.length) {
      // Audio captured while the socket is down is lost.
      if (socket.readyState === 1) {
        const chunk = audio.subarray(offset, offset + 3200).toString("base64");
        if (kind === "realtime") socket.sendRealtimeAudioInput({ event: "audio_input", audio: chunk });
        else socket.transcribe({ audio: chunk, sample_rate: 16000, encoding: "audio/wav" });
      }
      await sleep(100);
    }
    socket.on("close", () => {});
    socket.close();
  }

  // Sends the text once per connection, so a new connection after a drop gets it again.
  async function speak(language, text = TEXT[language]) {
    const socket = await client.textToSpeechStreaming.connect({
      model: "bulbul:v3",
      send_completion_event: "true",
    });
    let finished = false;
    let bytes = 0;
    socket.on("open", () => {
      bytes = 0;
      socket.configureConnection({ type: "config", data: { language_code: language, speaker: "shubh" } });
      socket.convert(text);
      socket.flush();
    });
    socket.on("message", (message) => {
      if (message.type === "audio") bytes += Buffer.from(message.data.audio, "base64").length;
      else if (message.type === "event" && message.data.event_type === "final") {
        emit("audio", { bytes, text });
        finished = true;
      } else if (message.type === "error") {
        emit("error", { message: message.data.message });
        finished = true;
      }
    });
    socket.on("error", (error) => emit("error", { message: error.message }));
    socket.on("close", (event) => emit("closed", { code: event.code }));
    while (!finished && Date.now() < deadline) await sleep(50);
    socket.on("close", () => {});
    socket.close();
  }

  function unsupported() {
    if (!["reconnect", "errors", "keyterms", "odia", "models", "defaults", "confidence"].includes(check))
      return `Unknown check: ${check}`;
  }

  const byVariant = (extraRealtime, extraLegacy) => {
    if (variant === "realtime") return listen("realtime", "hi-IN", "hi", extraRealtime);
    if (variant === "legacy") return listen("legacy", "hi-IN", "hi", extraLegacy);
  };

  const checks = {
    models: () => chat(variant ?? "sarvam-105b"),
    defaults: () => (variant === "tts" ? tts("hi-IN", {}) : stt("hi-IN", "hi", {})),
    // Each API's own auto-detect value. The SDK adds no confidence field.
    confidence: () => {
      if (variant === "realtime") return listen("realtime", "auto", "hi");
      if (variant === "legacy") return listen("legacy", "unknown", "hi");
      return stt("unknown", "hi");
    },
    keyterms: () => {
      const extra = { keyterms: JSON.stringify(KEYTERMS) };
      return byVariant(extra, extra) ?? stt("hi-IN", "hi", { model: "saaras:v4", keyterms: KEYTERMS });
    },
    odia: () => {
      if (variant === "tts") return tts("od-IN");
      // The SDK's types spell Odia or-IN for realtime and od-IN everywhere else.
      if (variant === "realtime") return listen("realtime", "or-IN", "od");
      if (variant === "legacy") return listen("legacy", "od-IN", "od");
      return stt("od-IN", "od");
    },
    reconnect: () => {
      if (variant === "tts") return speak("hi-IN", LONG_TEXT);
      return listen(variant === "legacy" ? "legacy" : "realtime", "hi-IN", "hi");
    },
    errors: () => {
      if (variant === "chat") return chat("sarvam-105b");
      if (variant === "tts") return speak("hi-IN");
      if (variant === "tts-rest") return tts("hi-IN");
      return byVariant() ?? stt("hi-IN", "hi");
    },
  };

  emit("started");
  const reason = unsupported();
  if (reason) emit("unsupported", { reason });
  else {
    try {
      await checks[check]();
    } catch (error) {
      emit("error", { message: String(error?.message ?? error) });
    }
  }
  emit("done");
  // A reconnecting socket can keep timers alive after close.
  process.stdout.write("", () => process.exit(0));
}

main();
