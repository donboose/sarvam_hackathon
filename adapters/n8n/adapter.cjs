// Runs the node's execute() with a minimal context. Parameter defaults are filled by
// n8n-workflow and requests go through n8n-core's own helpers, so errors have the shape a
// workflow would see. The node's address is fixed, so it is redirected where n8n applies
// the credential to each request. The package is not changed.
const path = require("node:path");
const { createRequire } = require("node:module");
const { text: readText } = require("node:stream/consumers");
const { readFileSync } = require("node:fs");

const start = Date.now();
const emit = (event, fields = {}) =>
  process.stdout.write(JSON.stringify({ ms: Date.now() - start, event, ...fields }) + "\n");
console.log = console.info = console.warn = console.debug = console.error;

const load = createRequire(path.resolve(process.argv[2], "package.json"));
const { Sarvam } = load("n8n-nodes-sarvam/dist/nodes/Sarvam/Sarvam.node.js");
const { NodeHelpers } = load("n8n-workflow");
const { getRequestHelperFunctions } = load(
  path.resolve(
    process.argv[2],
    "node_modules/n8n-core/dist/execution-engine/node-execution-context/utils/request-helpers/factory.js",
  ),
);

const TEXT = { "hi-IN": "नमस्ते", "od-IN": "ନମସ୍କାର" };

async function execute(input, parameters, clip) {
  const type = new Sarvam();
  const node = { id: "1", name: "Sarvam AI", type: "sarvam", typeVersion: 1, position: [0, 0], parameters };
  const filled = NodeHelpers.getNodeParameters(
    type.description.properties,
    parameters,
    true,
    false,
    node,
    type.description,
  );
  const additionalData = {
    credentialsHelper: {
      getParentTypes: () => [],
      preAuthentication: async () => undefined,
      authenticate: async (credentials, _name, request) => ({
        ...request,
        url: request.url.replace("https://api.sarvam.ai", input.http),
        headers: { ...request.headers, "api-subscription-key": credentials.apiKey },
      }),
    },
  };
  const audio = clip && readFileSync(input.audio[clip]);
  let output;
  const context = {
    getInputData: () => [{ json: {} }],
    getNodeParameter: (name, _item, fallback) => filled[name] ?? fallback,
    getNode: () => node,
    getCredentials: async () => ({ apiKey: "test-key" }),
    continueOnFail: () => false,
  };
  context.helpers = {
    ...getRequestHelperFunctions({}, node, additionalData),
    assertBinaryData: () => ({ fileName: `${clip}.wav`, mimeType: "audio/wav" }),
    getBinaryDataBuffer: async () => audio,
    prepareBinaryData: async (buffer, fileName, mimeType) => {
      output = buffer;
      return { fileName, mimeType, data: "" };
    },
  };
  const [[item]] = await type.execute.call(context);
  return { json: item.json, output };
}

async function main() {
  const input = JSON.parse(await readText(process.stdin));
  const { check, variant } = input;

  const stt = async (language, clip, options = {}) => {
    const { json } = await execute(
      input,
      {
        resource: "speech",
        operation: "speechToText",
        speechToTextOptions: { ...(language && { language_code: language }), ...options },
      },
      clip,
    );
    emit("transcript", { text: json.transcript, final: true });
  };
  const tts = async (language) => {
    const { output } = await execute(input, {
      resource: "speech",
      operation: "textToSpeech",
      text: TEXT[language],
      ttsTargetLanguage: language,
    });
    emit("audio", { bytes: output?.length ?? 0, text: TEXT[language] });
  };
  const chat = async (model) => {
    const { json } = await execute(input, {
      resource: "chat",
      operation: "complete",
      userMessage: "Reply with one word: namaste",
      ...(model && { chatModel: model }),
    });
    emit("reply", { text: json.choices?.[0]?.message?.content ?? "" });
  };

  function unsupported() {
    if (variant === "realtime" || variant === "legacy") return "The node has no streaming speech-to-text.";
    if (!["errors", "keyterms", "odia", "models", "defaults", "confidence"].includes(check))
      return `Unknown check: ${check}`;
  }

  emit("started");
  const reason = unsupported();
  if (reason) emit("unsupported", { reason });
  else {
    try {
      // The Model field is a fixed list, so another model cannot be chosen.
      const listed = new Sarvam().description.properties
        .find((property) => property.name === "chatModel")
        .options.map((option) => option.value);
      if (check === "models" && variant && !listed.includes(variant))
        emit("error", { message: `${variant} is not in the node's model list (${listed.join(", ")})` });
      else if (check === "models") await chat(variant ?? "sarvam-105b");
      else if (check === "keyterms") await stt("hi-IN", "hi", { keyterms: "Vikas, Sarvam" });
      else if (check === "odia") await (variant === "tts" ? tts("od-IN") : stt("od-IN", "od"));
      else if (variant === "chat") await chat(check === "defaults" ? undefined : "sarvam-105b");
      else if (variant === "tts" || variant === "tts-rest") await tts("hi-IN");
      // With no language option the node sends none, as a new node does.
      else await stt(undefined, "hi");
    } catch (error) {
      // Every part of the error the editor can show.
      const data = error.context?.data;
      const parts = [error.message, error.description, ...(error.messages ?? []), data && JSON.stringify(data)];
      emit("error", { message: parts.filter(Boolean).join("\n") });
    }
  }
  emit("done");
}

main();
