"""Calls LiteLLM's `completion` with `sarvam/<model>`.

LiteLLM picks the path (/v1 or /v2) per model, and `api_base` would override that choice.
So the address is redirected in the httpx transport instead, keeping the path.
"""

import json
import os
import sys
import time

os.environ["LITELLM_LOCAL_MODEL_COST_MAP"] = "True"
# Anything that is not the fake server must not reach the internet.
os.environ["HTTPS_PROXY"] = "http://127.0.0.1:9"
os.environ["NO_PROXY"] = "127.0.0.1,localhost"

# Keep stdout for events only.
OUT = os.fdopen(os.dup(1), "w")
os.dup2(2, 1)

START = time.monotonic()


def emit(event, **fields):
    ms = int((time.monotonic() - START) * 1000)
    print(json.dumps({"ms": ms, "event": event, **fields}, ensure_ascii=False), file=OUT, flush=True)


def redirect(base):
    import httpx

    send = httpx.Client.send

    def patched(self, request, *args, **kwargs):
        url = str(request.url)
        if url.startswith("https://api.sarvam.ai"):
            request.url = httpx.URL(url.replace("https://api.sarvam.ai", base, 1))
            request.headers["host"] = request.url.netloc.decode()
        return send(self, request, *args, **kwargs)

    httpx.Client.send = patched


def unsupported(check, variant):
    if check not in ("errors", "models") or (check == "errors" and variant not in (None, "chat")):
        return "The sarvam provider has chat only."


def main():
    inp = json.loads(sys.stdin.read())
    check, variant = inp["check"], inp.get("variant")
    emit("started")
    reason = unsupported(check, variant)
    if reason:
        emit("unsupported", reason=reason)
    else:
        redirect(inp["http"])
        import litellm

        model = variant if check == "models" and variant else "sarvam-105b"
        try:
            reply = litellm.completion(
                model=f"sarvam/{model}",
                api_key="test-key",
                messages=[{"role": "user", "content": "Reply with one word: namaste"}],
                timeout=inp["timeout_ms"] / 1000,
            )
            emit("reply", text=reply.choices[0].message.content or "")
        except Exception as error:
            emit("error", message=str(error))
    emit("done")


main()
