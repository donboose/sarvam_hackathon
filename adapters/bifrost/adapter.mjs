// Starts a Bifrost HTTP gateway for one check and calls its OpenAI-compatible API, as an app
// would. The gateway's own network_config.base_url setting points Sarvam at the fake server.
import { spawn } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { text as readText } from "node:stream/consumers";

const start = Date.now();
const emit = (event, fields = {}) =>
  process.stdout.write(JSON.stringify({ ms: Date.now() - start, event, ...fields }) + "\n");
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const input = JSON.parse(await readText(process.stdin));
const { check, variant } = input;
const signal = AbortSignal.timeout(input.timeout_ms - 1000);
const TEXT = { "hi-IN": "नमस्ते, आप कैसे हैं?", "od-IN": "ନମସ୍କାର, ଆପଣ କେମିତି ଅଛନ୍ତି?" };

function freePort() {
  return new Promise((resolve) => {
    const server = createServer().listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });
}

async function startGateway(folder) {
  const config = {
    $schema: "https://www.getbifrost.ai/schema",
    // A gateway run from this file alone, with no database. By default inference also asks for
    // a virtual key, which is the gateway's own access control and not under test.
    client: { enforce_auth_on_inference: false },
    config_store: { enabled: false },
    logs_store: { enabled: false },
    providers: {
      sarvam: {
        keys: [{ name: "test", value: "test-key", weight: 1, models: ["*"] }],
        network_config: { base_url: input.http, allow_private_network: true },
      },
    },
  };
  writeFileSync(join(folder, "config.json"), JSON.stringify(config));
  const port = await freePort();
  const args = ["-host", "127.0.0.1", "-port", String(port), "-app-dir", folder, "-log-level", "warn"];
  // Its logs go to stderr, so stdout holds only events.
  const gateway = spawn(process.argv[2], args, { stdio: ["ignore", 2, 2] });
  const url = `http://127.0.0.1:${port}`;
  while (!signal.aborted && gateway.exitCode === null) {
    try {
      if ((await fetch(`${url}/health`, { signal })).ok) return { gateway, url };
    } catch {}
    await sleep(100);
  }
  gateway.kill("SIGKILL");
  throw new Error("The gateway did not start.");
}

/** Sends one request and returns the response, or throws what the caller was told. */
async function call(url, options) {
  const response = await fetch(url, { method: "POST", signal, ...options });
  if (response.ok) return response;
  const body = await response.text();
  let message = body;
  try {
    message = JSON.parse(body).error.message;
  } catch {}
  throw new Error(`HTTP ${response.status}: ${message}`);
}

const json = (body) => ({
  headers: { "content-type": "application/json" },
  body: JSON.stringify(body),
});

async function chat(url, model) {
  const body = { model: `sarvam/${model}`, messages: [{ role: "user", content: "Reply with one word: namaste" }] };
  const reply = await (await call(`${url}/v1/chat/completions`, json(body))).json();
  emit("reply", { text: reply.choices[0].message.content });
}

async function transcribe(url, clip, language, extra = {}) {
  const form = new FormData();
  form.append("file", new Blob([readFileSync(input.audio[clip])], { type: "audio/wav" }), "audio.wav");
  form.append("model", "sarvam/saaras:v3");
  if (language !== "auto") form.append("language", language);
  for (const [name, value] of Object.entries(extra)) form.append(name, value);
  const reply = await (await call(`${url}/v1/audio/transcriptions`, { body: form })).json();
  const scores = reply.confidence === undefined ? {} : { confidence: reply.confidence };
  emit("transcript", { text: reply.text, final: true, language: reply.language, ...scores });
}

async function speak(url, language) {
  const body = { model: "sarvam/bulbul:v3", voice: "shubh", input: TEXT[language], language_code: language };
  const audio = Buffer.from(await (await call(`${url}/v1/audio/speech`, json(body))).arrayBuffer());
  const data = audio.subarray(audio.indexOf("data") + 8);
  let peak = 0;
  for (let at = 0; at + 1 < data.length; at += 2) peak = Math.max(peak, Math.abs(data.readInt16LE(at)));
  emit("audio", { bytes: audio.length, peak });
}

const checks = {
  errors: (url) => {
    if (variant === "chat") return chat(url, "sarvam-105b");
    if (variant === "tts-rest") return speak(url, "hi-IN");
    return transcribe(url, "hi", "hi-IN");
  },
  confidence: (url) => transcribe(url, input.language === "auto" ? "ta" : "hi", input.language),
  // Sent as an extra form field, the way any extra setting is passed to the gateway.
  keyterms: (url) => transcribe(url, "hi", "hi-IN", { keyterms: JSON.stringify(["Vikas", "Sarvam"]) }),
  odia: (url) => (variant === "tts" ? speak(url, "od-IN") : transcribe(url, "od", "od-IN")),
  models: (url) => chat(url, variant ?? "sarvam-105b"),
};

emit("started");
if (!checks[check]) emit("unsupported", { reason: `Unknown check: ${check}` });
else {
  const folder = mkdtempSync(join(tmpdir(), "bifrost-"));
  let gateway;
  try {
    const started = await startGateway(folder);
    gateway = started.gateway;
    await checks[check](started.url);
  } catch (error) {
    emit("error", { message: String(error?.message ?? error) });
  } finally {
    gateway?.kill("SIGKILL");
    rmSync(folder, { recursive: true, force: true });
  }
}
emit("done");
