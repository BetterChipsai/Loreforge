"""The name cascade over a real SQLite index of invented names: the fuzzy stage against a
reference scorer (ids, exact scores and order, ties included), the phonetic stage against a
row-by-row reference, and whole Resolutions for every route through `resolve`. No vectors and
no model: the dense stage is a scripted stub."""
from __future__ import annotations

import random
import types

import pytest
from rapidfuzz import fuzz, process

from src.config import Config
from src.index import db
from src.ingest.entities import Entity
from src.ingest.textnorm import normalize_name
from src.retrieve.cascade import Resolver
from src.retrieve.phonetic import phonetic_keys


def _resolver(tmp_path, names, aliases=(), dense=None) -> Resolver:
    """Entities e000, e001, … named `names` (page = position + 1), `aliases` as (alias, id)."""
    cfg = Config()
    cfg.root = tmp_path
    cfg.paths.index_dir = "index"
    con = db.connect(cfg.index_dir)
    for i, name in enumerate(names):
        db.upsert_entity(con, Entity(id=f"e{i:03d}", name=name, kind="creature",
                                     source_pdf="Book.pdf", pages=[i + 1]))
    for alias, eid in aliases:
        db.upsert_alias(con, alias, eid, "test")
    con.commit()
    scripted = dense or {}
    index = types.SimpleNamespace(con=con, dense=lambda table, q, k: scripted.get(q, []))
    return Resolver(cfg, index)


# --- fuzzy stage -----------------------------------------------------------------------------
def _reference_fuzzy(r: Resolver, norm_q: str, limit: int = 8) -> list[tuple[str, float]]:
    """The fuzzy stage as first written: one Python scorer call per name and alias through
    process.extract. Kept as the oracle for (entity id, score) and their order."""
    items = [(eid, norm) for eid, _n, norm in db.name_rows(r.con)]
    items += [(eid, norm) for eid, _al, norm in db.alias_rows(r.con)]
    choices = {i: norm for i, (_eid, norm) in enumerate(items)}
    w1 = r.cfg.matching.fuzzy.token_set_weight
    w2 = r.cfg.matching.fuzzy.partial_weight
    floor = r.cfg.matching.fuzzy.min_score

    def scorer(q, c, **kw):
        base = w1 * fuzz.token_set_ratio(q, c) + w2 * fuzz.partial_ratio(q, c)
        nq, nc = len(q.split()), len(c.split())
        if nq and nc:
            base *= min(1.0, (min(nq, nc) / max(nq, nc)) / 0.6)
        return base

    results = process.extract(norm_q, choices, scorer=scorer, limit=limit * 2)
    best: dict[str, float] = {}
    for _norm, score, idx in results:
        if score < floor:
            continue
        eid = items[idx][0]
        best[eid] = max(best.get(eid, 0.0), score / 100.0)
    return [(eid, score) for eid, score in sorted(best.items(), key=lambda kv: -kv[1])[:limit]
            if db.get_entity(r.con, eid)]


def _fuzzy(r: Resolver, norm_q: str, *args) -> list[tuple[str, float]]:
    out = r._fuzzy(norm_q, *args)
    assert all(c.stage == "fuzzy" and type(c.score) is float for c in out)
    return [(c.entity.id, c.score) for c in out]


_WORDS = ("ash ember owl bear owlbear dragon dragn wyrmling of the mask tree apple aple warden "
          "Äpfel naïve Straße x 7").split()


def _name(rng: random.Random, most: int = 4) -> str:
    return " ".join(rng.choice(_WORDS) for _ in range(rng.randint(0, most)))


def _queries(rng: random.Random, n: int) -> list[str]:
    fixed = ["", " ", "x", "owlbear", "mask of the owlbear", "ASH  Dragon", "äpfel", "naive tree",
             "the the the the the the the", "aple dragn", "strasse 7", "wyrmlin", "é", "ß"]
    out = list(fixed)
    while len(out) < n:
        q = _name(rng, 6)
        cut = rng.random()
        out.append(q[:-1] if cut < 0.3 else q[1:] if cut < 0.4 else q)
    return out


@pytest.mark.parametrize("n_names", [0, 1, 2, 5, 15, 16, 17, 60, 400])
def test_fuzzy_stage_matches_the_reference_scorer(tmp_path, n_names):
    """Equal scores rest on rapidfuzz's cdist returning what its scorer functions return, which
    the locked rapidfuzz does: a failure after a rapidfuzz upgrade means the stage must be
    checked again, not this test loosened."""
    rng = random.Random(1000 + n_names)
    names = [_name(rng) for _ in range(n_names)]
    ids = [f"e{i:03d}" for i in range(n_names)] + ["e-gone"]     # e-gone: alias of no entity
    aliases = [(_name(rng), rng.choice(ids)) for _ in range(n_names // 2 + (n_names > 0))]
    r = _resolver(tmp_path, names, aliases)
    seen = 0
    for q in _queries(rng, 120):
        for norm_q in (normalize_name(q), q):                    # also as typed, un-normalized
            got = _fuzzy(r, norm_q)
            assert got == _reference_fuzzy(r, norm_q), (n_names, norm_q)
            seen += len(got)
    assert seen or n_names < 2                                   # the comparison is not vacuous


def test_fuzzy_stage_matches_the_reference_for_other_limits_and_weights(tmp_path):
    rng = random.Random(7)
    names = [_name(rng) for _ in range(80)]
    r = _resolver(tmp_path, names, [(_name(rng), f"e{rng.randrange(80):03d}") for _ in range(40)])
    queries = _queries(rng, 40)
    for limit in (8, 3, 1, 0, -1, 40, 200):
        for q in queries:
            assert _fuzzy(r, normalize_name(q), limit) == \
                _reference_fuzzy(r, normalize_name(q), limit), (limit, q)
    for w1, w2, floor in ((0.5, 0.5, 70), (1.0, 0.0, 0), (0.0, 1.0, 55), (0.3, 0.9, 100),
                          (-0.5, 1.2, -10), (-1.0, -1.0, -500)):   # below 0 never matched
        r.cfg.matching.fuzzy.token_set_weight = w1
        r.cfg.matching.fuzzy.partial_weight = w2
        r.cfg.matching.fuzzy.min_score = floor
        for q in queries:
            assert _fuzzy(r, normalize_name(q)) == _reference_fuzzy(r, normalize_name(q)), \
                (w1, w2, floor, q)
    # a pool in which every name scores below 0: above the floor, and still no match
    few = _resolver(tmp_path / "few", ["Ash Wyrmling", "Ash Dragon", "Ember Ash"], [])
    few.cfg.matching.fuzzy.token_set_weight = few.cfg.matching.fuzzy.partial_weight = -1.0
    few.cfg.matching.fuzzy.min_score = -500
    assert _fuzzy(few, "ash") == _reference_fuzzy(few, "ash") == []


_NAMES = ["Ash Wyrmling", "Ember Wyrmling", "Tallow Lamp Dragon", "Cinderhorn Dragon",
          "Mask of the Owlbear", "Gloomcap Owlbear", "Marsh Warden", "Marsh Warden",
          "Müller's Hound", "Thornback Schreiter", "Fysh Knight", "Fish Night"]
_ALIASES = [("Lampwyrm", "e002"), ("Bog Keeper", "e006"), ("Bog Keeper", "e007"),
            ("Hornling", "e003"), ("Ghost Alias", "e999")]


@pytest.fixture
def lib(tmp_path) -> Resolver:
    return _resolver(tmp_path, _NAMES, _ALIASES)


def test_fuzzy_stage_golden_scores(lib):
    # the exact scores (here and in the resolve tests) are the locked rapidfuzz's: if an upgrade
    # moves one, check the stage against the reference above before touching the numbers
    assert _fuzzy(lib, "talow lamp dragn") == [("e002", 0.9397058823529412)]
    # a fragment of a longer name is penalised by the word-count ratio; a tie keeps row order
    assert _fuzzy(lib, "wyrmling") == [("e000", 0.8333333333333335), ("e001", 0.8333333333333335)]
    assert _fuzzy(lib, "owlbear") == [("e005", 0.8333333333333335)]     # not 'Mask of the …'
    assert _fuzzy(lib, "hornlin") == [("e003", 0.96)]                   # through its alias
    assert _fuzzy(lib, "ghost alias") == []                             # alias of no entity
    assert _fuzzy(lib, "grskvel doombeast") == [] and _fuzzy(lib, "") == []


# --- phonetic stage --------------------------------------------------------------------------
def _reference_phonetic(r: Resolver, core: str) -> list[str]:
    qkeys = phonetic_keys(core)
    return [eid for eid, name, _norm in db.name_rows(r.con) if qkeys & phonetic_keys(name)]


def _phonetic(r: Resolver, core: str) -> list[str]:
    out = r._phonetic(core)
    assert all(c.stage == "phonetic" and c.score == 0.82 for c in out)
    return [c.entity.id for c in out]


def test_phonetic_stage_lists_every_entity_sharing_a_key_in_row_order(tmp_path):
    names = ["Fish Night", "Zarn Hollow", "Fisch Nite", "Fysh Knight", "Phish Nyte", "Jäger",
             "Yaeger", "Fish Night", "Sarn Holow", "?!", ""]
    r = _resolver(tmp_path, names)
    assert _phonetic(r, "fish night") == ["e000", "e002", "e004", "e007"]
    assert _phonetic(r, "Fisch Nite") == ["e000", "e002", "e004", "e007"]
    assert _phonetic(r, "sarn hollow") == ["e001", "e008"]
    assert _phonetic(r, "jager") == ["e005", "e006"]         # two keys of one name, listed once
    assert _phonetic(r, "grskvel") == []
    assert _phonetic(r, "?! 42") == [] and _phonetic(r, "") == []      # no letters, no keys
    for q in names + ["fysh", "night", "holow zarn", "yäger", "x"]:
        assert _phonetic(r, q) == _reference_phonetic(r, q), q


def test_phonetic_stage_matches_the_reference_on_random_names(tmp_path):
    rng = random.Random(11)
    sounds = "fi fy phi sh sch ni ny kni te ght za sa rn ho ll l ow jä yae ger c x".split()

    def word():
        return "".join(rng.choice(sounds) for _ in range(rng.randint(1, 4)))

    names = [" ".join(word() for _ in range(rng.randint(1, 2))) for _ in range(150)]
    r = _resolver(tmp_path, names)
    hits = 0
    for q in names[:40] + [word() for _ in range(80)]:
        got = _phonetic(r, q)
        assert got == _reference_phonetic(r, q), q
        hits += len(got)
    assert hits > 80


# --- resolve: every route, whole Resolutions -------------------------------------------------
def _flat(res):
    return (res.decision, res.stage, res.query, res.core,
            (res.top.entity.id, res.top.score, res.top.stage) if res.top else None,
            [(c.entity.id, c.score, c.stage) for c in res.candidates], res.resolved_from,
            res.message)


def test_resolve_exact_and_alias_routes(lib):
    assert _flat(lib.resolve("show me the ash wyrmling")) == (
        "answer", "exact", "show me the ash wyrmling", "ash wyrmling", ("e000", 1.0, "exact"),
        [("e000", 1.0, "exact")], None, "Resolved to Ash Wyrmling via exact.")
    assert _flat(lib.resolve("mueller's hound"))[:5] == (
        "answer", "exact", "mueller's hound", "mueller's hound", ("e008", 1.0, "exact"))
    assert _flat(lib.resolve("marsh warden")) == (
        "disambiguate", "exact", "marsh warden", "marsh warden", None,
        [("e006", 1.0, "exact"), ("e007", 1.0, "exact")], None,
        "No exact 'marsh warden'. Did you mean: 1. Marsh Warden ([Book.pdf p.7]) · "
        "2. Marsh Warden ([Book.pdf p.8])?")
    assert _flat(lib.resolve("Lampwyrm")) == (
        "answer", "alias", "Lampwyrm", "Lampwyrm", ("e002", 0.97, "alias"),
        [("e002", 0.97, "alias")], "Tallow Lamp Dragon",
        "Resolved 'Lampwyrm' → Tallow Lamp Dragon (via alias).")
    assert _flat(lib.resolve("bog keeper")) == (
        "disambiguate", "alias", "bog keeper", "bog keeper", None,
        [("e006", 0.97, "alias"), ("e007", 0.97, "alias")], None,
        "No exact 'bog keeper'. Did you mean: 1. Marsh Warden ([Book.pdf p.7]) · "
        "2. Marsh Warden ([Book.pdf p.8])?")
    assert _flat(lib.resolve("ghost alias"))[:2] == ("not_found", "not_found")   # dangling alias


def test_resolve_fuzzy_and_phonetic_routes(lib):
    assert _flat(lib.resolve("talow lamp dragn")) == (
        "answer", "fuzzy", "talow lamp dragn", "talow lamp dragn",
        ("e002", 0.9397058823529412, "fuzzy"), [("e002", 0.9397058823529412, "fuzzy")],
        "Tallow Lamp Dragon", "Resolved 'talow lamp dragn' → Tallow Lamp Dragon (via fuzzy).")
    assert _flat(lib.resolve("wyrmling")) == (
        "disambiguate", "fuzzy", "wyrmling", "wyrmling", None,
        [("e000", 0.8333333333333335, "fuzzy"), ("e001", 0.8333333333333335, "fuzzy")], None,
        "No exact 'wyrmling'. Did you mean: 1. Ash Wyrmling ([Book.pdf p.1]) · "
        "2. Ember Wyrmling ([Book.pdf p.2])?")
    assert _flat(lib.resolve("fisch nite")) == (
        "disambiguate", "phonetic", "fisch nite", "fisch nite", None,
        [("e011", 0.82, "phonetic")], None,
        "No exact 'fisch nite'. Did you mean: 1. Fish Night ([Book.pdf p.12])?")
    assert _flat(lib.resolve("Shreiter Thornbak")) == (
        "disambiguate", "fuzzy", "Shreiter Thornbak", "Shreiter Thornbak", None,
        [("e009", 0.8128205128205128, "fuzzy")], None,
        "No exact 'Shreiter Thornbak'. Did you mean: 1. Thornback Schreiter ([Book.pdf p.10])?")


def test_resolve_pools_the_best_stage_per_entity_and_refuses_semantic_only(tmp_path):
    dense = {"wyrmling": [("e001", 0.91), ("e003", 0.5), ("e-gone", 0.99)],
             "grskvel doombeast": [("e004", 0.52), ("e000", 0.48)]}
    r = _resolver(tmp_path, _NAMES, _ALIASES, dense)
    # e001's dense score beats its fuzzy score; e000 keeps fuzzy; the pool is sorted by score
    assert _flat(r.resolve("wyrmling")) == (
        "disambiguate", "semantic", "wyrmling", "wyrmling", None,
        [("e001", 0.91, "semantic"), ("e000", 0.8333333333333335, "fuzzy"),
         ("e003", 0.5, "semantic")], None,
        "No exact 'wyrmling'. Did you mean: 1. Ember Wyrmling ([Book.pdf p.2]) · "
        "2. Ash Wyrmling ([Book.pdf p.1]) · 3. Cinderhorn Dragon ([Book.pdf p.4])?")
    assert _flat(r.resolve("grskvel doombeast")) == (
        "not_found", "not_found", "grskvel doombeast", "grskvel doombeast", None,
        [("e004", 0.52, "semantic"), ("e000", 0.48, "semantic")], None,
        "No 'grskvel doombeast' in your library. Nearest (NOT a match): Mask of the Owlbear "
        "([Book.pdf p.5]) · Ash Wyrmling ([Book.pdf p.1])")


def test_resolve_with_nothing_to_offer(lib, tmp_path):
    assert _flat(lib.resolve("grskvel doombeast")) == (
        "not_found", "not_found", "grskvel doombeast", "grskvel doombeast", None, [], None,
        "'grskvel doombeast' is not in your library.")
    empty = _resolver(tmp_path / "empty", [])
    assert _flat(empty.resolve("the owlbear")) == (
        "not_found", "not_found", "the owlbear", "owlbear", None, [], None,
        "'owlbear' is not in your library.")
    assert empty._fuzzy("owlbear") == [] and empty._phonetic("owlbear") == []
