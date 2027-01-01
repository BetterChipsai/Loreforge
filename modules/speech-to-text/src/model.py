"""The speech model: pieces of a recording in, what was said out."""

import re
from pathlib import Path

import numpy as np
import torch
from transformers import AutoModelForSpeechSeq2Seq, AutoProcessor

from src.audio import RATE
from src.chunks import LONGEST
from src.heard import GpuMemory, Heard, Word

# More than anybody says in one piece. It ends a model that repeats itself.
MOST_TOKENS = 512


def device() -> str:
    return "gpu" if torch.cuda.is_available() else "cpu"


def _fast_bf16() -> bool:
    """Whether the processor calculates in the model's own, short numbers. That is twice as fast
    and takes half the memory, but without the instructions for it, it is ten times slower."""
    try:
        known = Path("/proc/cpuinfo").read_text()
    except OSError:
        return False
    return re.search(r"\b(avx512_bf16|amx_bf16|bf16)\b", known) is not None


class Model:
    def __init__(self, folder: Path):
        gpu = device() == "gpu"
        self.device = "cuda" if gpu else "cpu"
        # How many pieces it hears at once. Halved whenever the GPU has too little memory for it.
        self.batch = 8 if gpu else 1
        if gpu:
            kind = torch.bfloat16 if torch.cuda.is_bf16_supported() else torch.float16
        else:
            kind = torch.bfloat16 if _fast_bf16() else torch.float32
        self.processor = AutoProcessor.from_pretrained(folder, local_files_only=True)
        longest = self.processor.feature_extractor.max_audio_clip_s
        if longest * RATE < LONGEST:
            raise RuntimeError(f"The model hears only {longest} s at once.")
        try:
            self.model = AutoModelForSpeechSeq2Seq.from_pretrained(
                folder, local_files_only=True, use_safetensors=True, dtype=kind
            ).to(self.device)
        except torch.OutOfMemoryError as error:
            raise GpuMemory from error
        self.model.eval()
        # `MOST_TOKENS` takes its place. With both, the library warns at every piece.
        self.model.generation_config.max_length = None

    def hear(self, pieces: list[np.ndarray], language: str) -> list[Heard]:
        try:
            return self._hear(pieces, language)
        except torch.OutOfMemoryError as error:
            if len(pieces) == 1:
                raise GpuMemory from error
        torch.cuda.empty_cache()
        self.batch = half = len(pieces) // 2
        return [
            heard
            for start in range(0, len(pieces), half)
            for heard in self.hear(pieces[start : start + half], language)
        ]

    @torch.inference_mode()
    def _hear(self, pieces: list[np.ndarray], language: str) -> list[Heard]:
        sound = [piece.astype(np.float32) / 32768 for piece in pieces]
        inputs = self.processor.apply_transcription_request(
            sound, language=language, processor_kwargs={"sampling_rate": RATE}
        ).to(self.model.device, dtype=self.model.dtype)
        if len(inputs["input_features"]) != len(pieces):
            raise RuntimeError("The model's processor cut a piece in two.")
        output = self.model.generate(
            **inputs, max_new_tokens=MOST_TOKENS, return_alignment_logits=True
        )
        texts = self.processor.decode(output.sequences, skip_special_tokens=True)
        timed = self.processor.align_word_timestamps(
            texts, output.alignment_logits, inputs["attention_mask"], language=language
        )
        return [
            Heard(
                text,
                [
                    Word(word["text"].strip(), *(round(time * 1000) for time in word["timestamp"]))
                    for word in times["chunks"]
                ],
            )
            for text, times in zip(texts, timed, strict=True)
        ]
