"""Where things are, and the few numbers a server can set."""

import os
from pathlib import Path

RECORDINGS = Path(os.environ.get("SPEECH_RECORDINGS_DIR", "/data/recordings"))
MODELS = Path(os.environ.get("SPEECH_MODELS_DIR", "/models"))
MAX_UPLOAD_BYTES = int(os.environ.get("SPEECH_MAX_UPLOAD_MB", "4096")) * 1024 * 1024
# The model knows more languages. These are the ones that are tried.
LANGUAGES = ["de", "en"]
