"""Question-topic signals: stems, the FTS query, heading lines, and the OCR-tolerant heading
match under its library-rarity guard. Pure functions — no index, no model."""
from __future__ import annotations

from src.retrieve.topic import Topic, fts_query, headings, query_words, stem


def test_stem_keeps_words_recognisable():
    assert stem("grappling") == "grappl"
    assert stem("injuries") == "injury"
    assert stem("chases") == "chase" and stem("Chase's") == "chase"
    assert stem("crafted") == "craft"
    assert stem("class") == "class" and stem("status") == "status"     # not a plural -s
    assert stem("rogues") == "rogue" and stem("cats") == "cats"          # short words keep -s


def test_query_words_drop_question_filler():
    assert query_words("How does grappling work?") == ["grappling"]
    assert query_words("What are the rules for madness?") == ["madness"]
    assert query_words("What’s the Dread Baron's AC?") == ["Dread", "Baron's", "AC"]
    assert query_words("how does it work?") == ["how", "does", "it", "work"]   # all filler


def test_fts_query_is_stemmed_prefix_terms_and_quoted():
    assert fts_query("How does grappling work?") == '"grappl"*'
    assert fts_query("crafting magic items") == '"craft"* OR "magic"* OR "item" OR "items"'
    assert fts_query("What's the Dread Baron's AC?") == '"dread"* OR "baron"* OR "ac"'
    q = fts_query('drop table "x" OR NEAR(a b) -- grappling*')
    assert q.count('"') % 2 == 0 and "NEAR(" not in q and "--" not in q    # no FTS syntax leaks
    assert fts_query("?!") == '""'


def test_fts_query_always_matches_the_word_as_typed():
    # regression: a short stem became an exact term that is a different word or none at all
    # ('ranged' -> "rang"), and an -ies stem prefix misses the plural ('injury'* vs 'injuries')
    assert fts_query("How do ranged attacks work?") == '"rang" OR "ranged" OR "attack"*'
    assert fts_query("cursed items") == '"curs" OR "cursed" OR "item" OR "items"'
    assert fts_query("healing") == '"heal" OR "healing"'
    assert fts_query("lingering injuries") == '"linger"* OR "injury"* OR "injuries"'


def test_headings_follow_a_finished_line():
    text = ("You can climb a wall with an Athletics check.\nGRAPPLING\nWhen you want to grab "
            "a creature, use the\nSpecial Attack\naction.")
    assert headings(text) == [(46, "GRAPPLING")]       # 'Special Attack' continues a sentence


def test_heading_cover_and_exact_heading():
    t = Topic("How does crafting magic items work?")
    assert t.heading_cover("Intro text.\nCrafting Magic Items\nBody.") == 1.0
    assert t.exact_heading("Intro text.\nCrafting Magic Items\nBody.") == "Crafting Magic Items"
    # a heading naming more than the topic covers it but is not exact
    assert t.exact_heading("Intro.\nCrafting Magic Items For Wizards\nBody.") is None
    assert t.heading_bonus("Intro.\nCRAFTING MAGIC ITEMS\nBody.", 0.04, 0.10) == 0.04 + 0.10
    assert t.heading_bonus("Intro.\nMagic Items\nBody.", 0.04, 0.10) == 0.04     # covers 2/3
    assert t.heading_bonus("No heading here at all.", 0.04, 0.10) == 0.0


def _df(table):
    return lambda s: table.get(s, 0)


def test_ocr_misread_heading_matches_only_when_rare():
    # 'Macic' is an OCR slip of 'magic' (44 vs 10,269 passages) -> exact topic heading
    t = Topic("How does crafting magic items work?", df=_df({"magic": 10269, "macic": 44}))
    assert t.exact_heading("Text.\nCRAFTING A Macic ITEM\nBody.") == "CRAFTING A Macic ITEM"
    # without a frequency table no fuzzy match is made
    assert Topic("How does crafting magic items work?").exact_heading(
        "Text.\nCRAFTING A Macic ITEM\nBody.") is None


def test_real_word_one_edit_away_is_not_a_match():
    # regression: 'cover' matched 'Coven' headings, 'flank' matched a consumables 'Flask' section
    t = Topic("How does cover work?", df=_df({"cover": 3454, "coven": 373}))
    assert t.heading_cover("Text.\nCoven\nBody.") == 0.0
    t = Topic("How does flanking work?", df=_df({"flank": 158, "flask": 427}))
    assert t.heading_bonus("Text.\nFlask\nBody.", 0.04, 0.10) == 0.0
    t = Topic("How do chases work?", df=_df({"chase": 307, "phase": 405}))
    assert t.exact_heading("Text.\nPhase\nBody.") is None


def test_short_words_never_fuzzy_match():
    t = Topic("What does a dart do?", df=_df({"dart": 900, "dark": 1}))
    assert t.heading_cover("Text.\nDark\nBody.") == 0.0          # < 5 chars: exact only


def test_mentions_and_name_cover():
    t = Topic("Who is Commander Brannigan Thorne?")
    assert t.mentioned_in("the commander of the watch")
    assert not t.mentioned_in("an unrelated paragraph")
    assert t.name_cover("Commander Brannigan Thorne (CR 7)") == 1.0
    assert t.name_cover("Bloody Thorn") == 1 / 3
