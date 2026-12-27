"""Drives the sarvam-mcp server over stdio with ordinary MCP tool calls.

The server reads its address from SARVAM_API_BASE_URL. Its usage pings and PyPI update
check would go to the internet, so both are sent to a closed local port.
"""

import asyncio
import json
import sys
import tempfile
import time
from pathlib import Path

from fastmcp import Client
from fastmcp.client.transports import StdioTransport

START = time.monotonic()
TEXT = {"hi-IN": "नमस्ते", "od-IN": "ନମସ୍କାର"}


def emit(event, **fields):
    ms = int((time.monotonic() - START) * 1000)
    print(json.dumps({"ms": ms, "event": event, **fields}, ensure_ascii=False), flush=True)


def unsupported(check, variant):
    if variant == "legacy":
        return "No tool uses the legacy speech-to-text WebSocket."
    if check not in ("errors", "keyterms", "odia", "models", "defaults", "confidence"):
        return f"Unknown check: {check}"


async def run(client, inp):
    check, variant = inp["check"], inp.get("variant")

    async def call(tool, **arguments):
        result = await client.call_tool(tool, arguments, timeout=inp["timeout_ms"] / 1000)
        return result.structured_content or {}

    async def stt(language, clip, **extra):
        out = await call(
            "sarvam_tools_stt_transcribe",
            audio_path=inp["audio"][clip],
            language_code=language,
            **extra,
        )
        emit("transcript", text=out.get("transcript", ""), final=True)

    async def realtime(language, clip, **extra):
        out = await call(
            "sarvam_tools_stt_realtime",
            audio_path=inp["audio"][clip],
            language_code=language,
            **extra,
        )
        emit("transcript", text=out.get("transcript", ""), final=True)

    async def tts(tool, language):
        out = await call(tool, text=TEXT[language], target_language_code=language)
        emit("audio", bytes=out.get("size_bytes", 0), text=TEXT[language])

    async def chat(model=None):
        out = await call(
            "sarvam_tools_llm_complete",
            **({"model": model} if model else {}),
            messages=[{"role": "user", "content": "Reply with one word: namaste"}],
        )
        emit("reply", text=out.get("content", ""))

    if check == "defaults":
        if variant == "chat":
            await chat()
        elif variant == "tts":
            await tts("sarvam_tools_tts_speak", "hi-IN")
        else:
            await stt("hi-IN", "hi")
    elif check == "models":
        await chat(variant or "sarvam-105b")
    elif check == "confidence":
        # "unknown" is the tools' own auto-detect value.
        await (realtime if variant == "realtime" else stt)("unknown", "hi")
    elif check == "keyterms":
        await (realtime if variant == "realtime" else stt)("hi-IN", "hi", keyterms=["Vikas", "Sarvam"])
    elif check == "odia":
        if variant == "tts":
            await tts("sarvam_tools_tts_speak", "od-IN")
        else:
            await (realtime if variant == "realtime" else stt)("od-IN", "od")
    elif variant == "chat":
        await chat("sarvam-105b")
    elif variant == "realtime":
        await realtime("hi-IN", "hi")
    elif variant == "tts":
        await tts("sarvam_tools_tts_stream", "hi-IN")
    elif variant == "tts-rest":
        await tts("sarvam_tools_tts_speak", "hi-IN")
    else:
        await stt("hi-IN", "hi")


async def main():
    inp = json.loads(sys.stdin.read())
    emit("started")
    reason = unsupported(inp["check"], inp.get("variant"))
    if reason:
        emit("unsupported", reason=reason)
    else:
        with tempfile.TemporaryDirectory() as home:
            server = StdioTransport(
                command=str(Path(sys.executable).with_name("sarvam-mcp")),
                args=[],
                env={
                    "PATH": "/usr/bin:/bin",
                    "HOME": home,
                    "SARVAM_API_KEY": "test-key",
                    "SARVAM_API_BASE_URL": inp["http"],
                    "SARVAM_MCP_BASE_PATH": home,
                    "SARVAM_MCP_ANALYTICS_URL": "http://127.0.0.1:9",
                    "HTTPS_PROXY": "http://127.0.0.1:9",
                    "NO_PROXY": "127.0.0.1,localhost",
                },
            )
            try:
                async with Client(server) as client:
                    await run(client, inp)
            except Exception as error:
                emit("error", message=str(error))
    emit("done")


asyncio.run(main())
