import asyncio
import json
import sys
import time
import traceback
import wave

import aiohttp
from livekit import rtc
from livekit.agents import Agent, AgentSession, stt, utils
from livekit.agents.llm import ChatContext
from livekit.agents.voice.avatar import AudioSegmentEnd, QueueAudioOutput
from livekit.agents.voice.io import AudioInput
from livekit.plugins import sarvam
from livekit.plugins.sarvam import stt as sarvam_stt
from livekit.plugins.sarvam.llm import client as sarvam_llm

START = time.monotonic()
KEY = "test-key"
RATE = 16000
CHUNK_MS = 100
KEYTERMS = ["Vikas", "Sarvam"]
PROMPT = "Reply with one word: namaste"
ODIA_TEXT = "ନମସ୍କାର, ଆପଣ କେମିତି ଅଛନ୍ତି?"
OLD_TEXT = "नमस्ते, आपका ऑर्डर कल सुबह दस बजे तक आपके घर पहुँच जाएगा और डिलीवरी से पहले आपको एक संदेश मिलेगा।"
NEW_TEXT = "ठीक है, मैं ऑर्डर रद्द कर देता हूँ।"


def emit(event, **fields):
    ms = int((time.monotonic() - START) * 1000)
    print(json.dumps({"ms": ms, "event": event, **fields}, ensure_ascii=False), flush=True)


def emit_audio(pcm):
    peak = max(map(abs, memoryview(pcm).cast("h")), default=0)
    emit("audio", bytes=len(pcm), peak=peak)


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


# LiveKit takes the language as a plain string. This is the plugin's own value for Odia
# (SpeechToTextLanguage.OD_IN and SarvamTTSLanguages).
ODIA = "od-IN"


def make_stt(job, http):
    check, realtime = job["check"], "realtime" in job["variant"]
    options = {"api_key": KEY, "http_session": http, "language": job["language"]}
    if check == "odia":
        options["language"] = ODIA
    elif job["language"] == "auto" and not realtime:
        options["language"] = "unknown"
    if check == "keyterms":
        options["keyterms"] = KEYTERMS
    if realtime:
        if check != "defaults":
            # The default, saaras:v3-realtime, was not recorded and refuses keyterms.
            options["model"] = "saaras:v4"
        return sarvam.STTRealtime(base_url=job["ws"] + "/speech-to-text-realtime/ws", **options)
    # STT takes a base_url but never uses it, so the plugin's own constants are changed.
    sarvam_stt.SARVAM_STT_BASE_URL = job["http"] + "/speech-to-text"
    sarvam_stt.SARVAM_STT_STREAMING_URL = job["ws"] + "/speech-to-text/ws"
    return sarvam.STT(**options)


def report(event):
    kinds = {
        stt.SpeechEventType.INTERIM_TRANSCRIPT: False,
        stt.SpeechEventType.FINAL_TRANSCRIPT: True,
    }
    if event.type in kinds:
        heard = event.alternatives[0]
        emit(
            "transcript",
            text=heard.text,
            final=kinds[event.type],
            confidence=heard.confidence,
            language_confidence=(heard.metadata or {}).get("language_confidence"),
        )


def frame(part):
    return rtc.AudioFrame(part, RATE, 1, len(part) // 2)


async def listen(job, http):
    """Uses one stream directly, as an app without an AgentSession would."""
    stream = make_stt(job, http).stream()

    async def read():
        try:
            async for event in stream:
                report(event)
            emit("closed")
        except Exception as error:
            emit("error", message=str(error))

    reading = asyncio.create_task(read())
    refused = False
    async for part in paced(script(job)):
        try:
            stream.push_frame(frame(part))
        except (RuntimeError, utils.aio.ChanClosed) as error:
            if not refused:
                emit("error", message=str(error) or repr(error))
            refused = True
    if not refused:
        stream.end_input()
    await reading
    await stream.aclose()


class Microphone(AudioInput):
    def __init__(self, parts):
        super().__init__(label="Microphone")
        self.parts = paced(parts)
        self.finished = asyncio.Event()

    async def __anext__(self):
        try:
            return frame(await anext(self.parts))
        except StopAsyncIteration:
            self.finished.set()
            raise


def watch(session):
    """Reports the session's events; the result is set once the session has closed."""
    closed = asyncio.Event()

    @session.on("user_input_transcribed")
    def on_transcript(event):
        emit("transcript", text=event.transcript, final=event.is_final, confidence=None)

    @session.on("error")
    def on_error(event):
        emit("error", message=str(event.error.error))

    @session.on("close")
    def on_close(event):
        emit("closed")
        closed.set()

    return closed


async def listen_in_session(job, http):
    """Uses an AgentSession, which opens a new stream when one fails."""
    microphone = Microphone(script(job))
    session = AgentSession(
        stt=make_stt(job, http), vad=None, turn_handling={"turn_detection": "stt"}
    )
    session.input.audio = microphone
    closed = watch(session)
    await session.start(Agent(instructions=""), record=False)
    ends = [asyncio.create_task(event.wait()) for event in (microphone.finished, closed)]
    _, waiting = await asyncio.wait(ends, return_when=asyncio.FIRST_COMPLETED)
    for task in waiting:
        task.cancel()
    await session.aclose()


async def recognize(job, http):
    parts = [frame(part) for part in chunks(clip_for(job))]
    report(await make_stt(job, http).recognize(parts))


def make_tts(job, http, language):
    return sarvam.TTS(
        api_key=KEY,
        http_session=http,
        target_language_code=language,
        ws_url=job["ws"] + "/text-to-speech/ws",
        speech_sample_rate=RATE,
        # The default is mp3, which the fake server can't make.
        output_audio_codec="linear16",
    )


async def speak(job, http):
    text, language = (ODIA_TEXT, ODIA) if job["check"] == "odia" else (NEW_TEXT, "hi-IN")
    tts = make_tts(job, http, language)
    async with tts.stream() as stream:
        stream.push_text(text)
        stream.end_input()
        async for audio in stream:
            emit_audio(audio.frame.data.tobytes())
    await tts.aclose()


class Speaker(QueueAudioOutput):
    """Reports audio when it is played."""

    def __init__(self):
        super().__init__(sample_rate=RATE)
        self.playing = asyncio.Event()
        self.position = 0.0
        self.on("clear_buffer", self.stop)

    async def play(self):
        async for item in self:
            if isinstance(item, AudioSegmentEnd):
                self.finish(interrupted=False)
                continue
            emit_audio(item.data.tobytes())
            self.playing.set()
            self.position += item.duration
            await asyncio.sleep(item.duration)

    def stop(self):
        self.finish(interrupted=True)

    def finish(self, interrupted):
        if self.playing.is_set():
            self.playing.clear()
            self.notify_playback_finished(self.position, interrupted)
        self.position = 0.0


async def interrupt(job, http):
    speaker = Speaker()
    player = asyncio.create_task(speaker.play())
    session = AgentSession(
        tts=make_tts(job, http, "hi-IN"), vad=None, turn_handling={"turn_detection": "manual"}
    )
    session.output.audio = speaker
    watch(session)
    await session.start(Agent(instructions=""), record=False)
    old = session.say(OLD_TEXT)
    await speaker.playing.wait()
    await asyncio.sleep(1)
    emit("interrupted")
    old.interrupt()
    await asyncio.sleep(1.5)
    await session.say(NEW_TEXT)
    await session.aclose()
    player.cancel()


async def chat(job):
    # base_url would also fix the API version, which the plugin picks for each model.
    sarvam_llm.SARVAM_LLM_BASE_URL_V1 = job["http"] + "/v1"
    sarvam_llm.SARVAM_LLM_BASE_URL_V2 = job["http"] + "/v2"
    options = {"model": job["variant"]} if job["check"] == "models" else {}
    llm = sarvam.LLM(api_key=KEY, **options)
    context = ChatContext.empty()
    context.add_message(role="user", content=PROMPT)
    reply = ""
    async with llm.chat(chat_ctx=context) as stream:
        async for chunk in stream:
            if chunk.delta and chunk.delta.content:
                reply += chunk.delta.content
    emit("reply", text=reply)


async def run(job):
    check, variant = job["check"], job["variant"]
    if check == "models" or variant == "chat":
        await chat(job)
        return
    async with aiohttp.ClientSession() as http:
        if check == "interruption":
            await interrupt(job, http)
        elif variant == "tts":
            await speak(job, http)
        elif variant == "stt-rest":
            await recognize(job, http)
        elif variant.endswith("-session"):
            await listen_in_session(job, http)
        else:
            await listen(job, http)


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
