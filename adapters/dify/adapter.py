"""Calls the Dify plugin's model classes through `invoke`, as the plugin runtime does.

The plugin has a fixed address (https://api.sarvam.ai) and no setting for it, so requests are
redirected in the `requests` transport. The plugin's files are not changed.
"""

import os
import sys

# Anything that is not the fake server must not reach the internet.
os.environ["HTTPS_PROXY"] = "http://127.0.0.1:9"
os.environ["NO_PROXY"] = "127.0.0.1,localhost"

# Keep stdout for events only.
OUT = os.fdopen(os.dup(1), "w")
os.dup2(2, 1)

PLUGIN = sys.argv[1]
sys.path.insert(0, PLUGIN)

from dify_plugin.entities.model import AIModelEntity  # noqa: E402  (patches gevent first)
from dify_plugin.entities.model.message import UserPromptMessage  # noqa: E402

import glob  # noqa: E402
import json  # noqa: E402
import time  # noqa: E402

import requests  # noqa: E402
import yaml  # noqa: E402

START = time.monotonic()
TEXT = {"hi-IN": "नमस्ते", "od-IN": "ନମସ୍କାର"}
CREDENTIALS = {"api_key": "test-key"}


def emit(event, **fields):
    ms = int((time.monotonic() - START) * 1000)
    print(json.dumps({"ms": ms, "event": event, **fields}, ensure_ascii=False), file=OUT, flush=True)


def redirect(base):
    send = requests.adapters.HTTPAdapter.send

    def patched(self, request, **kwargs):
        request.url = request.url.replace("https://api.sarvam.ai", base, 1)
        kwargs["proxies"] = {}
        return send(self, request, **kwargs)

    requests.adapters.HTTPAdapter.send = patched


def build(cls, kind):
    schemas = []
    for path in sorted(glob.glob(f"{PLUGIN}/models/{kind}/*.yaml")):
        if not path.endswith("_position.yaml"):
            with open(path) as file:
                schemas.append(AIModelEntity(**yaml.safe_load(file)))
    return cls(model_schemas=schemas)


def chat(model):
    from models.llm.llm import SarvamLargeLanguageModel

    chunks = build(SarvamLargeLanguageModel, "llm").invoke(
        model,
        dict(CREDENTIALS),
        [UserPromptMessage(content="Reply with one word: namaste")],
        {},
        stream=True,
    )
    emit("reply", text="".join(c.delta.message.content or "" for c in chunks))


def stt(inp, clip):
    from models.speech2text.speech2text import SarvamSpeech2TextModel

    with open(inp["audio"][clip], "rb") as audio:
        text = build(SarvamSpeech2TextModel, "speech2text").invoke("saaras:v4", dict(CREDENTIALS), audio)
    emit("transcript", text=text, final=True)


def tts(language):
    from models.tts.tts import SarvamText2SpeechModel

    # Dify sends no language: the plugin picks it from the text. An empty voice means its default.
    audio = build(SarvamText2SpeechModel, "tts").invoke(
        "bulbul:v4-flash", "tenant", dict(CREDENTIALS), TEXT[language], ""
    )
    emit("audio", bytes=sum(len(chunk) for chunk in audio), text=TEXT[language])


def unsupported(check, variant):
    if check == "keyterms":
        return "Dify's speech-to-text interface takes only the audio, and the plugin sends no keyterms."
    if variant in ("realtime", "legacy"):
        return "The plugin has no streaming speech-to-text."
    if check not in ("errors", "odia", "models", "confidence"):
        return f"Unknown check: {check}"


def main():
    inp = json.loads(sys.stdin.read())
    check, variant = inp["check"], inp.get("variant")
    emit("started")
    reason = unsupported(check, variant)
    if reason:
        emit("unsupported", reason=reason)
    else:
        redirect(inp["http"])
        try:
            if check == "models":
                chat(variant or "sarvam-105b")
            elif check == "odia":
                tts("od-IN") if variant == "tts" else stt(inp, "od")
            elif variant == "chat":
                chat("sarvam-105b")
            elif variant in ("tts", "tts-rest"):
                tts("hi-IN")
            else:
                stt(inp, "hi")
        except Exception as error:
            emit("error", message=str(error))
    emit("done")


main()
