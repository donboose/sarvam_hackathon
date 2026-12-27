"""Drives langchain-sarvam's ChatSarvam. Its base_url option points it at the fake server."""

import json
import sys
import time

START = time.monotonic()


def emit(event, **fields):
    ms = int((time.monotonic() - START) * 1000)
    print(json.dumps({"ms": ms, "event": event, **fields}, ensure_ascii=False), flush=True)


def chat(job, model):
    from langchain_sarvam import ChatSarvam

    options = {"model": model} if model else {}
    llm = ChatSarvam(
        api_key="test-key",
        base_url=f"{job['http']}/v2",
        timeout=job["timeout_ms"] / 1000,
        **options,
    )
    emit("reply", text=llm.invoke("Reply with one word: namaste").content)


def main():
    job = json.loads(sys.stdin.read())
    check, variant = job["check"], job.get("variant")
    emit("started")
    if check not in ("defaults", "errors", "models"):
        emit("unsupported", reason=f"Unknown check: {check}")
    else:
        model = (variant or "sarvam-105b") if check == "models" else None
        try:
            chat(job, model)
        except Exception as error:
            emit("error", message=f"{type(error).__name__}: {error}")
    emit("done")


main()
