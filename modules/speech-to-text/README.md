# Speech to text

An optional module of Loreforge: it turns the recording of a session into a transcript, on your own server. Nothing is sent anywhere.

It is a small web service of its own (Python), which only Loreforge talks to. It shares no code, data or network with the other modules. `contract/` describes how the two talk.

## What it needs

- **Disk:** about 11 GB for the speech model, PyTorch and NVIDIA's libraries, and room for the recordings.
- **An NVIDIA GPU** with about 5 GB of free memory (an estimate).
- **Without a GPU** it runs on the processor. That takes up to 10 GB of memory, or half of it on a processor with bf16 instructions. Four cores of such a processor were 7 times as fast as the recording.

## How it works

1. **Upload.** The file is stored as it is. The format is told from its first bytes, and only MP3, WAV, FLAC, AAC, Ogg, MP4/M4A and Matroska/WebM are read (`src/audio.py`).
2. **Queue.** One recording at a time (`src/jobs.py`). The model runs in a process of its own (`src/worker.py`), which ends when nothing waits, so the GPU is free for the Assistant in between.
3. **Cutting.** The recording is cut at pauses into pieces of at most 30 seconds, and silence and steady noise are left out (`src/chunks.py`).
4. **Listening.** The model writes down each piece and says when each word was spoken (`src/model.py`). From that come lines with their times (`src/lines.py`).

A transcription can be stopped at any time, and after a restart it goes on where it was.

## The model

[Cohere Transcribe 2](https://huggingface.co/CohereLabs/cohere-transcribe-2.0) (2 billion parameters, Apache 2.0). `src/fetch.py` downloads one exact version of it and checks it. It needs no account.

The model can't tell voices apart. With one file for each player, Loreforge knows who speaks.

PyTorch and NVIDIA's libraries aren't in the image, because their licences don't go with a published AGPL image. They are downloaded with the model, in the exact versions of `uv.lock` (`src/gpu_packages.py`).

## Settings

| Variable | Default | |
|---|---|---|
| `MODULE_TOKEN` | none, required | The token Loreforge sends, at least 32 characters. The module manager sets it |
| `SPEECH_MAX_UPLOAD_MB` | `4096` | The largest recording it takes |
| `SPEECH_RECORDINGS_DIR` | `/data/recordings` | Where the recordings and transcripts are |
| `SPEECH_MODELS_DIR` | `/models` | Where the model and PyTorch are |

## Trying it by hand

With [uv](https://docs.astral.sh/uv/) on Linux, in this folder. The second command downloads about 8 GB.

```sh
uv sync
SPEECH_MODELS_DIR=~/speech-models uv run python -m src.fetch
SPEECH_MODELS_DIR=~/speech-models uv run python -m src.transcribe session.mp3 --language de
```

The tests need neither the model nor a GPU: `uv run pytest`, or `cargo xtask speech-ci`, which runs them in Docker as CI does.

Licence: AGPL-3.0-or-later, like the rest of Loreforge.
