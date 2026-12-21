"""Grounded Q&A + unified routing. Offline — a tiny real index (SQLite + LanceDB in a temp
dir, bag-of-words embedder), LLM monkeypatched."""
from __future__ import annotations

import pytest

from src.answer import llm
from src.answer.ask import answer_question
from src.answer.suggest import route_intent
from src.config import Config
from src.ingest.chunk import Passage
from src.ingest.entities import Entity
from tests._library import build_index

VOCAB = ["grappling", "grapple", "athletics", "check", "exhaustion", "rule", "strength",
         "dragon", "armor", "ac", "hit", "points", "level", "boss", "fey", "fairy"]


def _index(tmp_path, monkeypatch, passages=(), entities=()):
    return build_index(tmp_path, monkeypatch, VOCAB, list(passages), list(entities))


def _cfg():
    return Config()


# --- routing --------------------------------------------------------------
def test_route_intent():
    assert route_intent("how does grappling work?") == "ask"
    assert route_intent("what's the BBEG's AC?") == "ask"
    assert route_intent("tell me about the exhaustion rule") == "ask"
    assert route_intent("suggest a fey dragon") == "suggest"
    assert route_intent("a fairy dragon") == "suggest"
    assert route_intent("give me a scary boss") == "suggest"
    assert route_intent("what's a good boss for a level 5 party") == "suggest"


# --- Ollama call ----------------------------------------------------------
def test_call_ollama_keeps_model_loaded_and_uses_configured_timeout(monkeypatch):
    seen = {}

    class _Resp:
        def raise_for_status(self):
            pass

        def json(self):
            return {"message": {"role": "assistant", "content": "ok", "thinking": "hmm"},
                    "prompt_eval_count": 100, "eval_count": 5}

    def fake_post(url, json=None, timeout=None):
        seen.update(url=url, payload=json, timeout=timeout)
        return _Resp()

    monkeypatch.setattr(llm.httpx, "post", fake_post)
    cfg = _cfg()
    with pytest.raises(llm.NoModel):                                      # no model of its own
        llm._call_ollama(cfg, "hi")
    assert seen == {}
    with llm.use_model("gemma4:12b-it-q4_K_M", True):
        assert llm._call_ollama(cfg, "hi", system="sys") == "ok"        # never the thinking
    assert seen["payload"]["model"] == "gemma4:12b-it-q4_K_M"            # the caller's model
    assert seen["url"].endswith("/api/chat")
    assert seen["payload"]["messages"] == [{"role": "system", "content": "sys"},
                                           {"role": "user", "content": "hi"}]
    assert seen["payload"]["keep_alive"] == cfg.models.llm.keep_alive     # no 5-min unload
    assert seen["timeout"] == cfg.models.llm.timeout_s                   # covers a cold load
    assert seen["payload"]["options"]["num_predict"] == cfg.models.llm.num_predict  # fits num_ctx
    assert seen["payload"]["think"] is True                               # the caller's think

    with llm.use_model("inkling-2-mini:26b-a5b", "low"):
        llm._call_ollama(cfg, "hi")
    assert seen["payload"]["think"] == "low"
    with llm.use_model("qwen2.5:14b-instruct-q4_K_M", None):              # the model decides
        llm._call_ollama(cfg, "hi")
    assert "think" not in seen["payload"]


def test_model_names_and_installed_models(monkeypatch):
    assert llm.same_model("gemma4", "gemma4:latest")
    assert llm.same_model("hf.co/someone/model:q4", "hf.co/someone/model:q4")
    assert not llm.same_model("gemma4:12b", "gemma4:26b")
    for good in ("inkling-2-mini:26b-a5b", "hf.co/someone/model:Q4_K_M", "qwen4"):
        assert llm.MODEL_NAME.fullmatch(good)
    for bad in ("", " qwen4", "qwen4 ", "a;rm", "-x", "x" * 201, "a\nb"):
        assert not llm.MODEL_NAME.fullmatch(bad)

    class _Tags:
        status_code = 200

        def json(self):
            return {"models": [{"name": "inkling-2-mini:26b-a5b"}, {"bad": 1}, "x"]}

    monkeypatch.setattr(llm.httpx, "get", lambda url, timeout=None: _Tags())
    cfg = _cfg()
    cfg.models.llm.enabled = True
    assert llm.installed_models(cfg) == ["inkling-2-mini:26b-a5b"]
    cfg.models.llm.enabled = False
    assert llm.installed_models(cfg) is None


# --- prose grounding ------------------------------------------------------
def test_ground_qa_keeps_cited_drops_uncited_and_fabricated():
    sources = [("[A.pdf p.1]", "Grappling uses an Athletics check.")]
    text = ("Grappling uses an Athletics check [A.pdf p.1]. "     # cited -> keep
            "It also lets you fly at will. "                       # uncited -> drop
            "The DC is 30 [A.pdf p.1].")                           # fabricated number -> drop
    out = llm.ground_qa(text, sources)
    assert "Athletics check" in out
    assert "fly at will" not in out and "30" not in out


# --- answer_question ------------------------------------------------------
def _passages():
    return [Passage("a-p1-c0", "Grapple Rules.pdf", 1,
                    "Grappling in this book uses an Athletics check."),
            Passage("b-p2-c0", "House Rules.pdf", 2,
                    "Our house rule: grappling relies on a Strength contest."),
            Passage("z-p9-c0", "Flavor.pdf", 9, "The tavern smells of dragon musk and ale.")]


def test_no_llm_fallback_returns_passages(tmp_path, monkeypatch):
    monkeypatch.setattr(llm, "answer_from_passages", lambda cfg, q, s: None)  # no LLM
    idx = _index(tmp_path, monkeypatch, _passages())
    res = answer_question(idx.cfg, idx, "how does grappling work?")
    assert res.kind == "answer"
    assert "no LLM" in res.text and "[Grapple Rules.pdf p.1]" in res.text
    assert res.sources


def test_refusal_when_nothing_relevant(tmp_path, monkeypatch):
    calls = []
    monkeypatch.setattr(llm, "answer_from_passages", lambda cfg, q, s: calls.append(1))
    idx = _index(tmp_path, monkeypatch, _passages())
    res = answer_question(idx.cfg, idx, "quarterly spreadsheet audit")
    assert res.kind == "not_found" and not calls          # LLM never consulted


def test_duplicate_rules_both_cited(tmp_path, monkeypatch):
    monkeypatch.setattr(llm, "answer_from_passages", lambda cfg, q, s:
                        "One book uses Athletics [Grapple Rules.pdf p.1]. A house rule uses "
                        "Strength instead [House Rules.pdf p.2].")
    idx = _index(tmp_path, monkeypatch, _passages())
    res = answer_question(idx.cfg, idx, "how does grappling work?")
    assert res.kind == "answer"
    assert "[Grapple Rules.pdf p.1]" in res.text and "[House Rules.pdf p.2]" in res.text
    assert "Sources:" in res.text


def test_stat_question_uses_entity(tmp_path, monkeypatch):
    bbeg = Entity(id="v-bbeg", name="Dread Baron", kind="creature", source_pdf="Villains.pdf",
                  pages=[3], raw_span="Dread Baron. Armor Class 17. Hit Points 90.",
                  body_text="armor class ac")
    monkeypatch.setattr(llm, "answer_from_passages", lambda cfg, q, s:
                        "The Dread Baron has Armor Class 17 [Villains.pdf p.3].")
    idx = _index(tmp_path, monkeypatch, entities=[bbeg])
    res = answer_question(idx.cfg, idx, "what's the Dread Baron's ac?")
    assert res.kind == "answer" and "17" in res.text and "[Villains.pdf p.3]" in res.text


def test_ground_qa_keeps_abbreviations_decimals_and_bullets_intact():
    sources = [("[A.pdf p.1]", "Short-term starfever lasts 1d10 minutes, e.g. paralysis. "
                               "A dose lasts 1.5 hours.")]
    text = ("Starfever comes in three kinds:\n"                                  # uncited -> drop
            "- Short-term starfever lasts 1d10 minutes (e.g., paralysis) [A.pdf p.1].\n"
            "- A dose lasts 1.5 hours [A.pdf p.1]\n"                              # no final period
            "- Long-term starfever lasts ages.")                                  # uncited -> drop
    out = llm.ground_qa(text, sources)
    assert out.splitlines() == ["- Short-term starfever lasts 1d10 minutes (e.g., paralysis) "
                                "[A.pdf p.1].",
                                "- A dose lasts 1.5 hours [A.pdf p.1]"]


def test_sentences_splits_on_real_boundaries_only():
    s = llm.sentences("It works (e.g. at dusk) [Book.pdf p.12]. Costs 2.5 gp. Next line\nBullet two")
    assert s == ["It works (e.g. at dusk) [Book.pdf p.12].", "Costs 2.5 gp.", "Next line",
                 "Bullet two"]


# --- grounding regressions from live probes (reports/verify) -----------------------------
_BBEG = [("[BBEG.pdf p.10]", "Aldous Crowe, the trusted captain of the harbour guard, now "
                            "serves the Gutterking. Crowe was raised in a poor fishing family.")]


def test_tag_after_the_period_keeps_the_sentence():
    # N2: "... Gutterking. [BBEG.pdf p.10]" — the claim was dropped and only the bare tag shown
    out = llm.ground_qa("Crowe is the trusted captain of the harbour guard who serves the "
                        "Gutterking. [BBEG.pdf p.10]\nHe was raised in a poor fishing family. "
                        "[BBEG.pdf p.10]", _BBEG)
    assert out.splitlines() == [
        "Crowe is the trusted captain of the harbour guard who serves the Gutterking "
        "[BBEG.pdf p.10].", "He was raised in a poor fishing family [BBEG.pdf p.10]."]


def test_tag_only_output_is_empty():
    assert llm.ground_qa("[BBEG.pdf p.10]\n[BBEG.pdf p.10]", _BBEG) == ""


def test_misattributed_sentence_is_recited_to_the_supporting_source():
    # R3: a cure list from book C was cited to books A and B, which never mention it
    sources = [("[A.pdf p.70]", "Starfever is caused by comets; resist with a Wisdom save."),
               ("[B.pdf p.159]", "Short-term starfever lasts 1d10 minutes."),
               ("[C.pdf p.46]", "Curing starfever: rest under a dark sky, a trip to a hilltop "
                                "shrine, or a vigil at an old observatory.")]
    out = llm.ground_qa("Curing starfever needs rest under a dark sky, a hilltop trip or a vigil "
                        "at an old observatory [A.pdf p.70][B.pdf p.159].", sources)
    assert out == ("Curing starfever needs rest under a dark sky, a hilltop trip or a vigil at an "
                   "old observatory [C.pdf p.46].")


def test_sentence_no_source_supports_is_dropped():
    sources = [("[A.pdf p.1]", "Grappling uses an Athletics check.")]
    assert llm.ground_qa("Dragons hoard gold and sleep for centuries in volcanic lairs "
                         "[A.pdf p.1].", sources) == ""


def test_malformed_citations_resolve_to_the_exact_retrieved_tag():
    sources = [("[Ironvale/Rules_1_EN_2021-03-14.pdf p.214]",
                "Blight stacks: the stage rises by the amount in the effect.")]
    for cite in ("[Rules_1_EN_2021-03-14.pdf p.214]",         # folder left off
                 "[Ironvale/Rules_1_EN_2021-14.pdf p.214]",   # near-miss filename, same page
                 "[Ironvale/ Rules_1_EN_2021-03-14.pdf p.214]",   # stray space
                 "[p.214]"):                                   # only one file has that page
        out = llm.ground_qa(f"Blight stacks by the amount in the effect {cite}.", sources)
        assert out == ("Blight stacks by the amount in the effect "
                       "[Ironvale/Rules_1_EN_2021-03-14.pdf p.214].")


def test_unbracketed_citation_is_repaired_not_counted_as_a_number():
    # R6: "Realm Keeper's Guide.pdf p.142 provides …" — p.142 read as an invented number
    sources = [("[Realm Keeper's Guide.pdf p.142]",
                "Instead of rolling on the table, the character takes a new quirk of their "
                "choice.")]
    out = llm.ground_qa("Realm Keeper's Guide.pdf p.142 offers a variant: the character takes "
                        "a new quirk of their choice.", sources)
    # the book named as the subject keeps its title, and its tag cites this very sentence
    assert out.startswith("Realm Keeper's Guide [Realm Keeper's Guide.pdf p.142] offers a "
                          "variant")


def test_citation_covers_every_retrieved_chunk_of_that_page():
    sources = [("[Guide.pdf p.188]", "Hunters not in initiative order roll initiative."),
               ("[Guide.pdf p.188]", "The pursuit ends when one side gives up or the target "
                                     "hides.")]
    out = llm.ground_qa("Hunters roll initiative [Guide.pdf p.188]. The pursuit ends when the "
                        "target hides [Guide.pdf p.188][Guide.pdf p.188].", sources)
    assert out == ("Hunters roll initiative [Guide.pdf p.188]. The pursuit ends when the "
                   "target hides [Guide.pdf p.188].")


def test_unverifiable_answer_falls_back_without_claiming_no_llm(tmp_path, monkeypatch):
    monkeypatch.setattr(llm, "answer_from_passages", lambda cfg, q, s:
                        "Grappling is resolved by arm wrestling [Nowhere.pdf p.99].")
    idx = _index(tmp_path, monkeypatch, _passages())
    res = answer_question(idx.cfg, idx, "how does grappling work?")
    assert res.kind == "answer"
    assert "could not be verified" in res.text and "no LLM" not in res.text
    assert "[Grapple Rules.pdf p.1]" in res.text


def test_fallback_excerpt_centres_on_the_question():
    from src.answer.ask import _best_window
    text = ("Cover rules apply to ranged attacks. " * 12
            + "Festering injuries happen after a rusty blade cut or at 0 hit points.")
    win = _best_window(text, "are there rules for festering injuries?", 120)
    assert "Festering injuries happen" in win


def test_uncited_retrieved_book_is_listed_not_hidden(tmp_path, monkeypatch):
    # R1/R4: the model used one book and silently skipped another book's version
    monkeypatch.setattr(llm, "answer_from_passages", lambda cfg, q, s:
                        "Grappling uses an Athletics check [Grapple Rules.pdf p.1].")
    idx = _index(tmp_path, monkeypatch, _passages())
    res = answer_question(idx.cfg, idx, "how does grappling work?")
    head, also = res.text.split("Also in your library (not covered above):")
    assert "[House Rules.pdf p.2]" not in head
    assert "[House Rules.pdf p.2]" in also and "Strength contest" in also


def test_ellipsis_before_a_tag_is_dropped():
    sources = [("[A.pdf p.1]", "Snares are either woven or forged in nature.")]
    assert llm.ground_qa("Snares are woven or forged in nature… [A.pdf p.1].", sources) == \
        "Snares are woven or forged in nature [A.pdf p.1]."


def test_qa_prompt_has_no_example_sentence_to_echo():
    # R7: the model copied a quoted example sentence into every citation
    assert "free hand" not in llm._QA_SYSTEM and "…" not in llm._QA_SYSTEM


def test_tag_glued_after_the_period_still_splits_sentences():
    s = llm.sentences("Traps are magical.[A.pdf p.1] Pits are mechanical.[A.pdf p.2] Done")
    assert s == ["Traps are magical [A.pdf p.1].", "Pits are mechanical [A.pdf p.2].", "Done"]


def test_qa_prompt_asks_to_keep_qualifiers_and_flag_optional_rules():
    # R1/R3: "removed by a short or long rest" lost "gained during the chase"; optional rules
    # were presented as standard
    p = llm._QA_SYSTEM
    assert "Keep every condition and qualifier" in p
    assert all(w in p for w in ("only", "unless", "except", "optional", "setting-specific"))
    assert "optional or belongs to a particular setting" in p


# --- citation inheritance, end to end (R1, N1) -----------------------------------------------
def test_sentence_inheriting_a_citation_is_shown_and_its_source_listed(tmp_path, monkeypatch):
    monkeypatch.setattr(llm, "answer_from_passages", lambda cfg, q, s:
                        "Our house rule: grappling relies on a Strength contest. That is the "
                        "house rule for grappling [House Rules.pdf p.2].")
    idx = _index(tmp_path, monkeypatch, _passages())
    res = answer_question(idx.cfg, idx, "how does grappling work?")
    head, sources = res.text.split("\n\nSources:\n")
    assert head.startswith("Our house rule: grappling relies on a Strength contest. That is")
    assert "- [House Rules.pdf p.2]" in sources.split("\n\n")[0]


def test_answer_with_bulleted_tag_lines_is_not_sent_to_the_fallback(tmp_path, monkeypatch):
    # N1: "AC is 15 according to multiple sources:\n- [p.5]\n- [p.3]" fell back to passages
    monkeypatch.setattr(llm, "answer_from_passages", lambda cfg, q, s:
                        "Grappling uses an Athletics check or a Strength contest, depending on "
                        "the book:\n- [Grapple Rules.pdf p.1]\n- [House Rules.pdf p.2]")
    idx = _index(tmp_path, monkeypatch, _passages())
    res = answer_question(idx.cfg, idx, "how does grappling work?")
    assert "could not be verified" not in res.text
    assert res.text.startswith("Grappling uses an Athletics check or a Strength contest")
    assert "- [Grapple Rules.pdf p.1]\n- [House Rules.pdf p.2]" in res.text


# --- refusal (X1) ---------------------------------------------------------------------------
def _lore_index(tmp_path, monkeypatch):
    from src.answer import ask
    monkeypatch.setattr(ask, "_RARE_MIN", 2)        # a 4-passage library: rare = in <= 2
    return _index(tmp_path, monkeypatch, [           # lore only: nothing clears the floor
        Passage("l-p4-c0", "Lore.pdf", 4, "Malvek von Drathmoor keeps a dragon in Kesselgrad."),
        Passage("m-p1-c0", "Monsters.pdf", 1, "Dragon stats are listed in the appendix."),
        Passage("m-p2-c0", "Monsters.pdf", 2, "These dragon stats use the standard format."),
        Passage("m-p3-c0", "Monsters.pdf", 3, "Read the dragon stats block carefully.")])


def test_refusal_cites_where_the_name_occurs_instead_of_hinting_at_a_typo(tmp_path, monkeypatch):
    idx = _lore_index(tmp_path, monkeypatch)
    res = answer_question(idx.cfg, idx, "What are Malvek von Drathmoor's stats?")
    assert res.kind == "not_found"
    assert res.text == ("Nothing in your library answers “What are Malvek von Drathmoor's "
                        "stats?”. “Malvek von Drathmoor” is mentioned in: [Lore.pdf p.4] — but "
                        "none of those passages answer it.")
    assert "spelling" not in res.text and "exact name" not in res.text


def test_refusal_names_a_word_no_book_contains(tmp_path, monkeypatch):
    idx = _lore_index(tmp_path, monkeypatch)
    res = answer_question(idx.cfg, idx, "What are Malvek von Drathmore's stats?")
    assert "“Drathmore” does not appear in any book in your library." in res.text
    assert "“Malvek von” is mentioned in: [Lore.pdf p.4]" in res.text


def test_refusal_never_calls_a_split_or_accented_word_the_library_has_absent(tmp_path,
                                                                             monkeypatch):
    # review: 'half-orc', "can't" and 'Séverine' are no single full-text term (the tokenizer
    # splits at '-' and apostrophes and drops accents), so they were named as absent
    import re

    from src.answer import ask
    monkeypatch.setattr(ask, "_RARE_MIN", 2)
    idx = _index(tmp_path, monkeypatch, [
        Passage("f-p86-c0", "Feats.pdf", 86, "Prerequisite: Half-orc. You can't be surprised."),
        Passage("s-p106-c0", "Sea.pdf", 106, "Severine Calloway sings to sailors."),
        Passage("m-p1-c0", "Monsters.pdf", 1, "Dragon stats are listed in the appendix."),
        Passage("m-p2-c0", "Monsters.pdf", 2, "These dragon stats use the standard format.")])
    assert ask._df(idx, "half-orc") == 1 and ask._df(idx, "can't") == 1
    assert ask._df(idx, "Séverine") == 1 and ask._df(idx, "Half-orcs") == 1
    assert ask._df(idx, "yuan-ti") == 0
    for q, absent in (("Why can't a half-orc be a jedi?", "“jedi”"),
                      ("Tell me about the Séverine curse of Qwxpz", "“Qwxpz”")):
        text = ask._not_found(idx, q)
        missing = re.search(r"((?:“[^”]+”(?:, | and )?)+) (?:does|do) not appear", text)
        assert missing and absent in missing.group(1), text
        assert not any(w in missing.group(1) for w in ("half-orc", "can't", "Séverine")), text
    assert "“Séverine” is mentioned in: [Sea.pdf p.106]" in ask._not_found(
        idx, "Tell me about the Séverine curse of Qwxpz")


# --- fallback text (N1 low, R1) -------------------------------------------------------------
def test_fallback_lead_does_not_claim_verbatim_for_statblock_sources(tmp_path, monkeypatch):
    bbeg = Entity(id="v-bbeg", name="Dread Baron", kind="creature", source_pdf="Villains.pdf",
                  pages=[3], raw_span="Dread Baron. Armor Class 17. Hit Points 90.",
                  body_text="armor class ac")
    monkeypatch.setattr(llm, "answer_from_passages", lambda cfg, q, s: None)
    idx = _index(tmp_path, monkeypatch, entities=[bbeg])
    res = answer_question(idx.cfg, idx, "what's the Dread Baron's ac?")
    lead = res.text.splitlines()[0]
    assert "no LLM" in lead and "verbatim" not in lead and "stat lines" in lead
    assert "[Villains.pdf p.3]" in res.text


def test_fallback_lead_for_book_text_still_says_verbatim(tmp_path, monkeypatch):
    monkeypatch.setattr(llm, "answer_from_passages", lambda cfg, q, s: None)
    idx = _index(tmp_path, monkeypatch, _passages())
    res = answer_question(idx.cfg, idx, "how does grappling work?")
    assert "verbatim" in res.text.splitlines()[0]


def test_excerpt_shows_the_topic_not_text_that_ends_at_the_topic_word():
    # R1: a sea book's excerpt was boon text ending at "Chase Scenes A chase scene may be…"
    from src.answer.ask import _best_window
    text = ("Rare comet sightings grant a lucky charm to every sailor aboard. " * 4
            + "Chase Scenes. A chase scene may begin in thick fog. To set the difficulty of a "
            "chase, the DM picks checks. The crew loses the chase after 3 failures. A short "
            "chase needs 5 checks.")
    win = _best_window(text, "How do chases work?", 150)
    assert "difficulty of a chase" in win and "comet" not in win
    core = win.strip("…")                               # cut after a whole word, not mid-word
    assert win.endswith("…") and text[text.index(core) + len(core)] == " "
