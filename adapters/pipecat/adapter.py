import asyncio
import json
import sys
import time
import traceback
import wave

from pipecat.audio.vad.silero import SileroVADAnalyzer
from pipecat.frames.frames import (
    EndFrame,
    InputAudioRawFrame,
    InterimTranscriptionFrame,
    InterruptionWorkerFrame,
    LLMContextFrame,
    LLMFullResponseEndFrame,
    LLMTextFrame,
    OutputAudioRawFrame,
    TranscriptionFrame,
    TTSSpeakFrame,
)
from pipecat.pipeline.pipeline import Pipeline
from pipecat.pipeline.worker import PipelineParams, PipelineWorker
from pipecat.processors.aggregators.llm_context import LLMContext
from pipecat.processors.audio.vad_processor import VADProcessor
from pipecat.processors.frame_processor import FrameProcessor
from pipecat.services.sarvam.llm import SarvamLLMService
from pipecat.services.sarvam.stt import (
    SarvamHttpSTTService,
    SarvamRealtimeSTTService,
    SarvamSTTService,
)
from pipecat.services.sarvam.tts import SarvamTTSService
from pipecat.transcriptions.language import Language
from pipecat.transports.base_output import BaseOutputTransport
from pipecat.transports.base_transport import TransportParams
from pipecat.workers.runner import WorkerRunner
from sarvamai.environment import SarvamAIEnvironment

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


class App(FrameProcessor):
    """The end of the pipeline: reports what reaches the app."""

    def __init__(self):
        super().__init__()
        self.reply = ""
        self.replied = asyncio.Event()

    async def process_frame(self, frame, direction):
        await super().process_frame(frame, direction)
        if isinstance(frame, (TranscriptionFrame, InterimTranscriptionFrame)):
            result = frame.result if isinstance(frame.result, dict) else {}
            data = result.get("data") or result
            emit(
                "transcript",
                text=frame.text,
                final=isinstance(frame, TranscriptionFrame),
                confidence=data.get("confidence"),
                language_confidence=data.get(
                    "language_confidence", data.get("language_probability")
                ),
            )
        elif isinstance(frame, LLMTextFrame):
            self.reply += frame.text
        elif isinstance(frame, LLMFullResponseEndFrame):
            if self.reply:
                emit("reply", text=self.reply)
            self.replied.set()
        await self.push_frame(frame, direction)


class Speaker(BaseOutputTransport):
    """Reports audio when it is played."""

    def __init__(self):
        super().__init__(
            TransportParams(
                audio_out_enabled=True,
                audio_out_10ms_chunks=CHUNK_MS // 10,
                audio_out_auto_silence=False,
                audio_out_end_silence_secs=0,
            )
        )
        self.playing = asyncio.Event()

    async def start(self, frame):
        await super().start(frame)
        await self.set_transport_ready(frame)

    async def write_frame(self, frame):
        if not isinstance(frame, OutputAudioRawFrame):
            return False
        emit_audio(frame.audio)
        self.playing.set()
        await asyncio.sleep(CHUNK_MS / 1000)
        return True


async def run_pipeline(processors, talk):
    worker = PipelineWorker(
        Pipeline(processors),
        params=PipelineParams(audio_in_sample_rate=RATE, audio_out_sample_rate=RATE),
        enable_rtvi=False,
    )
    ready = asyncio.Event()

    @worker.event_handler("on_pipeline_started")
    async def on_started(worker, frame):
        ready.set()

    @worker.event_handler("on_pipeline_error")
    async def on_error(worker, frame):
        emit("error", message=frame.error)

    runner = WorkerRunner(handle_sigint=False)
    await runner.add_workers(worker)
    running = asyncio.create_task(runner.run())
    await ready.wait()
    await talk(worker)
    await worker.queue_frame(EndFrame())
    await running


def make_stt(job):
    check, variant = job["check"], job["variant"]
    options = {"api_key": KEY}
    if variant in ("realtime", "stt-realtime"):
        service = SarvamRealtimeSTTService
        options["base_url"] = job["ws"] + "/speech-to-text-realtime/ws"
    else:
        service = SarvamHttpSTTService if variant == "stt-rest" else SarvamSTTService
        # These two have no address option and use the Sarvam SDK's default environment.
        SarvamAIEnvironment.PRODUCTION.base = job["http"]
        SarvamAIEnvironment.PRODUCTION.production = job["ws"]
    if check == "keyterms":
        options["keyterms"] = KEYTERMS
    if check == "odia":
        language = Language.OR_IN
    else:
        # None asks for detection.
        language = None if job["language"] == "auto" else Language(job["language"])
    return service(settings=service.Settings(language=language), **options)


async def listen(job):
    stt = make_stt(job)

    if not isinstance(stt, SarvamHttpSTTService):

        @stt.event_handler("on_disconnected")
        async def on_disconnected(service):
            emit("closed")

    async def talk(worker):
        async for part in paced(script(job)):
            await worker.queue_frame(InputAudioRawFrame(part, RATE, 1))

    await run_pipeline([VADProcessor(vad_analyzer=SileroVADAnalyzer()), stt, App()], talk)


def make_tts(job, language):
    return SarvamTTSService(
        api_key=KEY,
        url=job["ws"] + "/text-to-speech/ws",
        sample_rate=RATE,
        settings=SarvamTTSService.Settings(language=language),
    )


async def speak(job):
    odia = job["check"] == "odia"
    text, language = (ODIA_TEXT, Language.OR_IN) if odia else (NEW_TEXT, Language.HI_IN)

    async def talk(worker):
        await worker.queue_frame(TTSSpeakFrame(text))
        await asyncio.sleep(4)

    await run_pipeline([make_tts(job, language), Speaker(), App()], talk)


async def interrupt(job):
    speaker = Speaker()

    async def talk(worker):
        await worker.queue_frame(TTSSpeakFrame(OLD_TEXT))
        await speaker.playing.wait()
        await asyncio.sleep(1)
        emit("interrupted")
        await worker.queue_frame(InterruptionWorkerFrame())
        await asyncio.sleep(1.5)
        await worker.queue_frame(TTSSpeakFrame(NEW_TEXT))
        await asyncio.sleep(4)

    await run_pipeline([make_tts(job, Language.HI_IN), speaker, App()], talk)


async def chat(job):
    # base_url would also fix the API version, which the service picks for each model.
    SarvamLLMService._DEFAULT_BASE_URL = job["http"]
    options = {}
    if job["check"] == "models":
        options["settings"] = SarvamLLMService.Settings(model=job["variant"])
    llm = SarvamLLMService(api_key=KEY, **options)
    app = App()

    async def talk(worker):
        context = LLMContext([{"role": "user", "content": PROMPT}])
        await worker.queue_frame(LLMContextFrame(context))
        await app.replied.wait()

    await run_pipeline([llm, app], talk)


async def run(job):
    if job["check"] == "models" or job["variant"] == "chat":
        await chat(job)
    elif job["check"] == "interruption":
        await interrupt(job)
    elif job["variant"] == "tts":
        await speak(job)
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
