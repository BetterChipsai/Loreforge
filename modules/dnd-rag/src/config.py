"""Typed configuration loaded from config.yaml, with environment overrides on top.

Relative paths are resolved against the project root (the directory containing config.yaml).

Environment overrides (applied by `load_config` after the YAML; see `apply_env`):

| Variable            | Overrides                                                         |
|---------------------|-------------------------------------------------------------------|
| `RAG_CONFIG`        | which config.yaml to load                                         |
| `RAG_PDF_DIR`       | `paths.pdf_dir`                                                   |
| `RAG_INDEX_DIR`     | `paths.index_dir` (and `paths.cache_dir` = `<index>/cache`, unless `RAG_CACHE_DIR` is set) |
| `RAG_CACHE_DIR`     | `paths.cache_dir` (the parse cache)                               |
| `RAG_MODELS_DIR`    | `paths.models_dir`                                                |
| `RAG_REPORTS_DIR`   | `paths.reports_dir`                                               |
| `RAG_TMP_DIR`       | `paths.tmp_dir` (scratch space for exports; default: system temp) |
| `OLLAMA_BASE_URL`   | `models.llm.base_url`                                             |
| `RAG_TOKEN`         | `server.token` (the API's bearer token; never written anywhere)  |
| `RAG_MAX_UPLOAD_MB` | `server.max_upload_mb` (default 1536)                             |

An empty variable counts as unset.
"""
from __future__ import annotations

import os
import tempfile
from collections.abc import Mapping
from functools import lru_cache
from pathlib import Path

import yaml
from pydantic import BaseModel, ConfigDict, Field


# --- nested config models (mirror config.yaml) -----------------------------
class Paths(BaseModel):
    pdf_dir: str = "data/pdfs"
    index_dir: str = "data/index"
    cache_dir: str = "data/index/cache"
    models_dir: str = "models"
    reports_dir: str = "reports"
    tmp_dir: str | None = None        # scratch space for exports; None = the system temp dir


class Logging(BaseModel):
    model_config = ConfigDict(populate_by_name=True)
    level: str = "INFO"
    as_json: bool = Field(default=False, alias="json")


class Router(BaseModel):
    min_chars_per_page: int = 120
    min_dict_word_ratio: float = 0.55
    dict_sample_tokens: int = 400


class Ocr(BaseModel):
    languages: list[str] = Field(default_factory=lambda: ["eng", "deu"])
    enabled: bool = True


class FidelityGate(BaseModel):
    enabled: bool = True
    numeric_fields_are_errors: bool = True
    proper_noun_check: bool = True


class Ingest(BaseModel):
    default_parser: str = "pymupdf"
    image_page_parser: str = "docling_vlm"
    image_page_fallback: str = "ocr"
    per_file: dict[str, str] = Field(default_factory=dict)
    # Suppress duplicate book variants (same book in Spread/Digital/Print/… layouts): index
    # one canonical (most entities), skip the rest. dedupe_min_overlap is a safety guard on
    # name-set Jaccard so two unrelated books that collide on a stripped stem aren't merged.
    dedupe_variants: bool = True
    dedupe_min_overlap: float = 0.15
    # ...or: share of the smaller file's 5-word text shingles found in the canonical's (for
    # editions with too few named entities to compare)
    dedupe_min_text_overlap: float = 0.6
    router: Router = Field(default_factory=Router)
    ocr: Ocr = Field(default_factory=Ocr)
    fidelity_gate: FidelityGate = Field(default_factory=FidelityGate)


class EmbeddingModel(BaseModel):
    repo: str = "BAAI/bge-m3"
    local_dir: str = "bge-m3"
    dim: int = 1024
    max_seq_len: int = 512
    query_prefix: str = ""


class RerankerModel(BaseModel):
    repo: str = "BAAI/bge-reranker-v2-m3"
    local_dir: str = "bge-reranker-v2-m3"


class VlmModel(BaseModel):
    name: str = "granite_docling"


class LlmModel(BaseModel):
    enabled: bool = False
    backend: str = "ollama"
    base_url: str = "http://ollama:11434"
    model: str = "qwen2.5:14b-instruct-q4_K_M"
    num_ctx: int = 8192        # room for ~5 books of context (run Ollama with a q8_0 KV cache)
    num_predict: int = 800     # answer-length cap: stays well inside timeout_s and num_ctx
    temperature: float = 0.0
    # Keep the model resident between chat turns (Ollama's default unloads after 5m idle,
    # so the next question pays a cold 14B load). Timeout covers a cold load + generation.
    keep_alive: str = "30m"
    timeout_s: float = 300.0


class Models(BaseModel):
    embedding: EmbeddingModel = Field(default_factory=EmbeddingModel)
    reranker: RerankerModel = Field(default_factory=RerankerModel)
    vlm: VlmModel = Field(default_factory=VlmModel)
    llm: LlmModel = Field(default_factory=LlmModel)


class IndexCfg(BaseModel):
    vector_store: str = "lancedb"
    qdrant_url: str = "http://qdrant:6333"
    vectors: list[str] = Field(default_factory=lambda: ["name", "body"])
    body_chunk_chars: int = 1800
    body_chunk_overlap: int = 200


class Rerank(BaseModel):
    enabled: bool = False
    top_n: int = 20


class Retrieve(BaseModel):
    top_k: int = 20
    final_k: int = 5
    rrf_k: int = 60
    rerank: Rerank = Field(default_factory=Rerank)


class Normalize(BaseModel):
    casefold: bool = True
    strip_punct: bool = True
    nfkd: bool = True
    umlaut_expand: bool = True
    collapse_ws: bool = True


class Fuzzy(BaseModel):
    token_set_weight: float = 0.6
    partial_weight: float = 0.4
    min_score: int = 70


class Phonetic(BaseModel):
    double_metaphone: bool = True
    koelner: bool = True


class Confidence(BaseModel):
    auto_answer_min: float = 0.85
    auto_answer_margin: float = 0.10
    not_found_max: float = 0.45
    candidates_min: int = 3
    candidates_max: int = 5
    # A semantic-only match (dense cosine ~0.5 for anything thematically close) is not
    # evidence an entity is in the library. When true, auto-answer/disambiguation require a
    # lexical stage (exact/alias/fuzzy/phonetic) above the floor; a semantic-only hit refuses.
    disambig_requires_lexical: bool = True


class Matching(BaseModel):
    normalize: Normalize = Field(default_factory=Normalize)
    fuzzy: Fuzzy = Field(default_factory=Fuzzy)
    phonetic: Phonetic = Field(default_factory=Phonetic)
    confidence: Confidence = Field(default_factory=Confidence)


class AnswerLlm(BaseModel):
    enabled: bool = False
    require_citations: bool = True
    drop_unverified_sentences: bool = True


class Answer(BaseModel):
    mode: str = "verbatim"
    show_source_dpi: int = 150
    llm: AnswerLlm = Field(default_factory=AnswerLlm)


class Suggest(BaseModel):
    """Grounded suggestion chatbot. Retrieves a CLOSED candidate pool from the corpus;
    the LLM only picks from it (never names an entity). Reuses models.llm for backend."""
    pool_k: int = 15                 # candidates handed to the LLM to choose from
    max_suggestions: int = 5         # suggestions returned per turn
    # cosine floor (bge-m3, normalized): measured on the real corpus, on-theme queries top
    # ~0.59-0.64 while off-domain/nonsense tops ~0.44-0.49 — 0.52 cleanly separates them.
    min_score: float = 0.52          # whole pool below -> "nothing in your library matches"
    history_turns: int = 6           # multi-turn memory depth used for query condensation
    # An entry satisfying every stated facet (all requested types / the CR range / a non-
    # creature kind) is admitted down to min_score - facet_relax; it is never shown bare.
    facet_relax: float = 0.05
    # Same-kind pool entries with stored body-vector cosine >= this are one entry (the same
    # statblock in two files); 0.97 keeps distinct same-name tables (<= 0.93) apart.
    dedupe_cos: float = 0.97
    include_kinds: list[str] = Field(
        default_factory=lambda: ["creature", "spell", "item", "feat", "subclass", "table"])


class Ask(BaseModel):
    """Grounded Q&A over full book text (rules / lore / character / NPC questions).
    Retrieves page-text passages (+ statblock entities) and the LLM answers only from them,
    citing each. Chunking uses index.body_chunk_chars / body_chunk_overlap."""
    candidate_k: int = 30          # passages pulled from each of BM25 and dense search
    passage_k: int = 16            # top-scored passages that seed context sections (more books)
    entity_pool: int = 8           # hybrid entity hits considered (all CR/level versions)
    entity_k: int = 4              # statblock entities added (NPC/stat questions)
    min_score: float = 0.5         # cosine floor; nothing above -> "not in your library"
    # context chars incl. 'Source k — [cite]:' headers (prose: ~4k tokens). The context is
    # also packed to an estimated token cap that leaves num_predict room in num_ctx, so a dense
    # table (every digit a token) fills fewer chars.
    max_context_chars: int = 16000


class Tables(BaseModel):
    """Roll-table extraction. Verbatim rows; the die/ranges are structural inference."""
    min_rows: int = 8            # a region needs at least this many (roll -> result) rows
    small_with_die_header: bool = True  # ...unless keyed 1..n under its own 'd<n>' header (d4/d6)
    emit_embedded: bool = True   # also pull tables out of prose/statblock books (needs_review)
    catalogue: bool = True       # link numbered "100 X" item/spell books into a d100 RollTable


class Server(BaseModel):
    host: str = "0.0.0.0"
    port: int = 8000
    # The API's bearer token. Only ever set from RAG_TOKEN; excluded from every dump.
    token: str | None = Field(default=None, exclude=True, repr=False)
    max_upload_mb: int = 1536         # largest accepted PDF upload (RAG_MAX_UPLOAD_MB)


class Config(BaseModel):
    model_config = ConfigDict(protected_namespaces=())

    paths: Paths = Field(default_factory=Paths)
    logging: Logging = Field(default_factory=Logging)
    ingest: Ingest = Field(default_factory=Ingest)
    models: Models = Field(default_factory=Models)
    index: IndexCfg = Field(default_factory=IndexCfg)
    retrieve: Retrieve = Field(default_factory=Retrieve)
    matching: Matching = Field(default_factory=Matching)
    answer: Answer = Field(default_factory=Answer)
    suggest: Suggest = Field(default_factory=Suggest)
    ask: Ask = Field(default_factory=Ask)
    tables: Tables = Field(default_factory=Tables)
    server: Server = Field(default_factory=Server)

    # not part of YAML; set by loader
    root: Path = Field(default_factory=Path.cwd, exclude=True)

    # --- resolved absolute paths ---
    def _p(self, rel: str) -> Path:
        p = Path(rel)
        return p if p.is_absolute() else (self.root / p)

    @property
    def pdf_dir(self) -> Path:
        return self._p(self.paths.pdf_dir)

    @property
    def index_dir(self) -> Path:
        return self._p(self.paths.index_dir)

    @property
    def cache_dir(self) -> Path:
        return self._p(self.paths.cache_dir)

    @property
    def models_dir(self) -> Path:
        return self._p(self.paths.models_dir)

    @property
    def reports_dir(self) -> Path:
        return self._p(self.paths.reports_dir)

    @property
    def tmp_dir(self) -> Path:
        return self._p(self.paths.tmp_dir) if self.paths.tmp_dir else Path(tempfile.gettempdir())

    def model_path(self, local_dir: str) -> Path:
        """Absolute path to a fetched model directory under models_dir."""
        return self.models_dir / local_dir


_PATH_VARS = {"RAG_PDF_DIR": "pdf_dir", "RAG_INDEX_DIR": "index_dir",
              "RAG_CACHE_DIR": "cache_dir", "RAG_MODELS_DIR": "models_dir",
              "RAG_REPORTS_DIR": "reports_dir", "RAG_TMP_DIR": "tmp_dir"}


def apply_env(cfg: Config, environ: Mapping[str, str] | None = None) -> Config:
    """Apply the environment overrides listed in the module docstring to `cfg` (in place) and
    return it. A malformed RAG_MAX_UPLOAD_MB raises ValueError: a typo must not silently fall
    back to a different limit."""
    env = os.environ if environ is None else environ

    def get(name: str) -> str | None:
        value = env.get(name)
        return value if value else None

    for var, attr in _PATH_VARS.items():
        if (value := get(var)) is not None:
            setattr(cfg.paths, attr, value)
    if get("RAG_INDEX_DIR") is not None and get("RAG_CACHE_DIR") is None:
        # the parse cache lives inside the index dir (<index>/cache), as in the YAML default
        cfg.paths.cache_dir = str(Path(cfg.paths.index_dir) / "cache")
    if (url := get("OLLAMA_BASE_URL")) is not None:
        cfg.models.llm.base_url = url
    if (token := get("RAG_TOKEN")) is not None:
        cfg.server.token = token
    if (mb := get("RAG_MAX_UPLOAD_MB")) is not None:
        value = int(mb.strip())
        if value <= 0:
            raise ValueError(f"RAG_MAX_UPLOAD_MB must be a positive number of MiB, not {mb!r}")
        cfg.server.max_upload_mb = value
    return cfg


def find_config_path(explicit: str | None = None) -> Path:
    if explicit:
        return Path(explicit).resolve()
    env = os.environ.get("RAG_CONFIG")
    if env:
        return Path(env).resolve()
    # walk up from cwd to find config.yaml
    cur = Path.cwd().resolve()
    for parent in [cur, *cur.parents]:
        cand = parent / "config.yaml"
        if cand.exists():
            return cand
    return (cur / "config.yaml").resolve()


@lru_cache(maxsize=8)
def load_config(path: str | None = None) -> Config:
    cfg_path = find_config_path(path)
    data: dict = {}
    if cfg_path.exists():
        with open(cfg_path, encoding="utf-8") as fh:
            data = yaml.safe_load(fh) or {}
    cfg = Config.model_validate(data)
    cfg.root = cfg_path.parent
    return apply_env(cfg)
