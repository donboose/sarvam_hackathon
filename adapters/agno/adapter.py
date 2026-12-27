"""Drives Agno's Sarvam model through an Agent. Its base_url option points it at the fake server."""

import json
import os
import sys
import time

START = time.monotonic()
os.environ["AGNO_TELEMETRY"] = "false"


def emit(event, **fields):
    ms = int((time.monotonic() - START) * 1000)
    print(json.dumps({"ms": ms, "event": event, **fields}, ensure_ascii=False), flush=True)


def chat(job, model):
    from agno.agent import Agent
    from agno.models.sarvam import Sarvam
    from agno.run.base import RunStatus

    options = {"id": model} if model else {}
    llm = Sarvam(
        api_key="test-key",
        base_url=f"{job['http']}/v2",
        timeout=job["timeout_ms"] / 1000,
        **options,
    )
    result = Agent(model=llm).run("Reply with one word: namaste")
    # A failed model call does not raise from Agent.run; it comes back as the run's status.
    if result.status == RunStatus.error:
        emit("error", message=str(result.content))
    else:
        emit("reply", text=result.content)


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
