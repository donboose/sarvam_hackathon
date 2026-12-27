import asyncio
import base64
import json
import sys
import time
import traceback
import wave

from sarvamai import AsyncSarvamAI, RealtimeAudioInput, RealtimeEnd
from sarvamai.environment import SarvamAIEnvironment

START = time.monotonic()
KEY = "test-key"
RATE = 16000
CHUNK_MS = 100
KEYTERMS = ["Vikas", "Sarvam"]
PROMPT = "Reply with one word: namaste"
ODIA_TEXT = "ନମସ୍କାର, ଆପଣ କେମିତି ଅଛନ୍ତି?"
NEW_TEXT = "ठीक है, मैं ऑर्डर रद्द कर देता हूँ।"


def emit(event, **fields):
    ms = int((time.monotonic() - START) * 1000)
    print(json.dumps({"ms": ms, "event": event, **fields}, ensure_ascii=False), flush=True)


def chunks(path):
    with wave.open(path) as clip:
        assert (clip.getframerate(), clip.getnchannels(), clip.getsampwidth()) == (RATE, 1, 2)
        size = RATE * CHUNK_MS // 1000
        while data := clip.readframes(size):
            yield data.ljust(size * 2, b"\0")


def silence(seconds):
    return [bytes(RATE * CHUNK_MS // 1000 * 2)] * int(seconds * 1000 / CHUNK_MS)


def clip_for(job):
    if job["check"] == "odia":
        return job["audio"]["od"]
    # Any language would do for detection; the recording of it used Tamil.
    return job["audio"][{"auto": "ta"}.get(job["language"], job["language"][:2])]


def script(job):
    """The caller's audio: a clip, said again after the drop when testing reconnects."""
    clip = list(chunks(clip_for(job)))
    if job["check"] == "reconnect":
        return clip + silence(4) + clip + silence(2)
    return clip + silence(2)


async def paced(parts):
    """Yields audio at the speed of a live call."""
    due = time.monotonic()
    for part in parts:
        yield part
        due += CHUNK_MS / 1000
        await asyncio.sleep(max(0, due - time.monotonic()))


# The SDK has no language list shared by its methods; each documents its own code for Odia.
ODIA = {"realtime": "or-IN", "legacy": "od-IN", "stt-rest": "od-IN", "tts": "od-IN"}


def make_client(job):
    environment = SarvamAIEnvironment(base=job["http"], creative=job["http"], production=job["ws"])
    return AsyncSarvamAI(environment=environment, api_subscription_key=KEY)


def connect(job):
    check, client = job["check"], make_client(job)
    realtime = "realtime" in job["variant"]
    options = {"language_code": job["language"]}
    if check == "odia":
        options["language_code"] = ODIA[job["variant"]]
    elif job["language"] == "auto" and not realtime:
        options["language_code"] = "unknown"
    if check == "keyterms":
        # Both sockets document this as a JSON array in a string.
        options["keyterms"] = json.dumps(KEYTERMS)
    if check != "defaults":
        options["model"] = "saaras:v4"
    if realtime:
        return client.speech_to_text_realtime_streaming.connect(**options)
    return client.speech_to_text_streaming.connect(
        input_audio_codec="pcm_s16le", vad_signals="true", **options
    )


def report(message):
    """Reports a message from any of the sockets."""
    kind = getattr(message, "event", None) or getattr(message, "type", None)
    if kind in ("transcript.partial", "transcript.final"):
        emit(
            "transcript",
            text=message.text,
            final=kind == "transcript.final",
            confidence=getattr(message, "confidence", None),
            language_confidence=getattr(message, "language_confidence", None),
        )
    elif kind == "data":
        emit(
            "transcript",
            text=message.data.transcript,
            final=True,
            confidence=getattr(message.data, "confidence", None),
            language_confidence=message.data.language_probability,
        )
    elif kind == "error":
        emit("error", message=message.json())


async def listen(job):
    realtime = "realtime" in job["variant"]
    async with connect(job) as socket:

        async def read():
            try:
                async for message in socket:
                    report(message)
                emit("closed")
            except Exception as error:
                emit("error", message=str(error) or repr(error))

        reading = asyncio.create_task(read())
        failed = False
        async for part in paced(script(job)):
            audio = base64.b64encode(part).decode()
            try:
                if realtime:
                    await socket.send_realtime_audio_input(RealtimeAudioInput(audio=audio))
                else:
                    await socket.transcribe(audio=audio)
            except Exception as error:
                if not failed:
                    emit("error", message=str(error) or repr(error))
                failed = True
        if realtime and not failed:
            await socket.send_realtime_end(RealtimeEnd())
            await asyncio.sleep(0.3)
        reading.cancel()


async def recognize(job):
    with open(clip_for(job), "rb") as clip:
        reply = await make_client(job).speech_to_text.transcribe(
            file=clip, model="saaras:v4", language_code=ODIA["stt-rest"]
        )
    emit("transcript", text=reply.transcript, final=True, confidence=None)


async def speak(job):
    odia = job["check"] == "odia"
    text, language = (ODIA_TEXT, ODIA["tts"]) if odia else (NEW_TEXT, "hi-IN")
    options = {"model": "bulbul:v3"} if odia else {}
    streaming = make_client(job).text_to_speech_streaming
    async with streaming.connect(send_completion_event="true", **options) as socket:
        await socket.configure(target_language_code=language, output_audio_codec="linear16")
        await socket.convert(text)
        await socket.flush()
        async for message in socket:
            report(message)
            if message.type == "audio":
                pcm = base64.b64decode(message.data.audio)
                emit("audio", bytes=len(pcm), peak=max(map(abs, memoryview(pcm).cast("h"))))
            elif message.type == "event":
                break


async def chat(job):
    if job["check"] == "defaults":
        emit("unsupported", reason="chat has no default model: completions_v2() requires one")
        return
    reply = await make_client(job).chat.completions_v2(
        model=job["variant"], messages=[{"role": "user", "content": PROMPT}]
    )
    emit("reply", text=reply.choices[0].message.content)


async def run(job):
    if job["check"] == "models" or job["variant"] == "chat":
        await chat(job)
    elif job["variant"] == "tts":
        await speak(job)
    elif job["variant"] == "stt-rest":
        await recognize(job)
    else:
        await listen(job)


async def main():
    job = {"language": "hi-IN"} | json.load(sys.stdin)
    emit("started")
    async with asyncio.timeout(job["timeout_ms"] / 1000) as limit:
        try:
            await run(job)
        except Exception as error:
            if limit.expired():
                raise
            traceback.print_exc()
            emit("error", message=str(error) or repr(error))
    emit("done")


asyncio.run(main())
