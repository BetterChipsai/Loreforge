"""Citation inheritance in llm.ground_qa: an uncited sentence or list line takes the citation of
the nearest cited sentence in its block (following, else preceding) and is kept only if that
source supports it. Regressions from the live probes in reports/verify (R1, R2, R3, R5, R6, N1,
N3); every fixture is synthetic."""
from __future__ import annotations

import re

from src.answer import llm


def _covering(out: str) -> list[tuple[str, list[str]]]:
    """(claim, tags) per kept sentence: its own tags, else those of the first tagged one after."""
    units = [s for ln in out.splitlines() for s in llm.sentences(ln)]
    res = []
    for k, s in enumerate(units):
        tags = next((llm._CITE.findall(u) for u in units[k:] if llm._CITE.findall(u)), [])
        res.append((llm._CITE.sub("", s), tags))
    return res


def _traceable(out: str, sources: list[tuple[str, str]]) -> None:
    """Every kept sentence is covered by a tag whose source holds its numbers and >= 2/3 of its
    content words — the rendering never leaves a claim pointing at a source that lacks it."""
    for claim, tags in _covering(out):
        assert tags, claim
        text = " ".join(t for c, t in sources if c in tags)
        ws = llm.content_words(claim) - {"yes"}
        assert len(ws & llm.content_words(text)) * 3 >= 2 * len(ws) or len(ws) < 3, claim
        norm = re.sub(r"[\s,]", "", text.lower())
        assert all(n in llm.extract_numbers(text)
                   or re.search(rf"(?<![\d.]){re.escape(n)}(?!\d|\.\d)", norm)
                   for n in llm.extract_numbers(claim)), claim


# --- R1: one tag per paragraph --------------------------------------------------------------
_DMG = [("[DMG.pdf p.252]",
         "A chase requires a quarry and at least one pursuer. Any participants not already in "
         "initiative order must roll initiative. The chase ends when one side drops out or the "
         "quarry escapes. A participant can freely use the Dash action a number of times equal "
         "to 3 + its Constitution modifier. Each additional Dash requires a DC 10 Constitution "
         "check.")]


def test_paragraph_cited_once_keeps_every_supported_sentence():
    text = ("A chase requires a quarry and one pursuer. Participants roll initiative if not "
            "already in initiative order. The chase ends when one side drops out or the quarry "
            "escapes. A participant can freely Dash 3 + its Constitution modifier times. "
            "Additional Dashes require a DC 10 Constitution check [DMG.pdf p.252].")
    out = llm.ground_qa(text, _DMG)
    assert out == text                     # the block keeps its single tag at the end
    _traceable(out, _DMG)


def test_inherited_sentence_with_a_number_the_source_lacks_is_dropped():
    out = llm.ground_qa("A participant can freely Dash 5 + its Constitution modifier times. "
                        "The chase ends when one side drops out [DMG.pdf p.252].", _DMG)
    assert out == "The chase ends when one side drops out [DMG.pdf p.252]."


# --- R2: a list cited once, after its last item ----------------------------------------------
def test_list_cited_after_its_last_item_keeps_the_lead_in_and_items():
    sources = [("[FF.pdf p.383]", "Exhaustion is measured in six levels. Level Effect 1st "
                                  "Disadvantage on ability checks 2nd Speed halved 3rd "
                                  "Disadvantage on attack rolls and saving throws 6th Death")]
    text = ("Exhaustion is measured in six levels. Each level has its own effect:\n"
            "1st Level: Disadvantage on ability checks.\n"
            "2nd Level: Speed halved.\n"
            "3rd Level: Disadvantage on attack rolls and saving throws.\n"
            "4th Level: Flying speed doubled.\n"                      # not in the source
            "6th Level: Death. [FF.pdf p.383]")
    out = llm.ground_qa(text, sources)
    assert out.splitlines() == [
        "Exhaustion is measured in six levels. Each level has its own effect:",
        "1st Level: Disadvantage on ability checks.",
        "2nd Level: Speed halved.",
        "3rd Level: Disadvantage on attack rolls and saving throws.",
        "6th Level: Death [FF.pdf p.383]."]
    _traceable(out, sources)


# --- R3 (low) / R5: an uncited opening sentence -------------------------------------------
def test_uncited_opening_sentence_inherits_the_next_citation():
    sources = [("[B1.pdf p.365]", "When you want to grab a creature, you can use the Attack "
                                  "action to make a special melee attack, a grapple. Make a "
                                  "Strength (Athletics) check contested by the target.")]
    text = ("To start a grapple, you use the Attack action to make a special melee attack. "
            "This needs a Strength (Athletics) check contested by the target [B1.pdf p.365].")
    assert llm.ground_qa(text, sources) == text


# --- R6: "… in the Dungeon Master's Guide." is the citation, not a claim ---------------------
_LI = [("[Dungeon Master's Guide.pdf p.272]",
        "LINGERING INJURIES. A creature might sustain a lingering injury when it takes a "
        "critical hit.")]


def test_naming_the_cited_book_does_not_count_against_support():
    text = ("Yes, there are rules for lingering injuries in the Dungeon Master's Guide.pdf. A "
            "creature might sustain a lingering injury on a critical hit "
            "[Dungeon Master's Guide.pdf p.272].")
    assert llm.ground_qa(text, _LI) == text


def test_unbracketed_on_page_citation_is_repaired():
    out = llm.ground_qa("According to the Dungeon Master's Guide.pdf on page 272, a creature "
                        "might sustain a lingering injury on a critical hit.", _LI)
    assert out == ("According to the [Dungeon Master's Guide.pdf p.272], a creature might "
                   "sustain a lingering injury on a critical hit.")


# --- N1: tags as list items under the claim ------------------------------------------------
def test_bulleted_tag_lines_attach_to_the_claim_above():
    sources = [(f"[S.pdf p.{p}]", f"Gradford (CR {cr}) Armor Class 15") for p, cr in
               ((3, 7), (4, 10), (5, 13))]
    text = ("The Armor Class of Gradford is 15 according to these sources:\n"
            "- [S.pdf p.5]\n* [S.pdf p.3]\n1. [S.pdf p.4]")
    assert llm.ground_qa(text, sources) == (
        "The Armor Class of Gradford is 15 according to these sources: [S.pdf p.5] "
        "[S.pdf p.3] [S.pdf p.4]")


def test_bulleted_tag_lines_alone_are_still_dropped():
    assert llm.ground_qa("- [S.pdf p.5]\n- [S.pdf p.3]", [("[S.pdf p.5]", "x"),
                                                         ("[S.pdf p.3]", "y")]) == ""


# --- N3: statblock lines under per-version headings ----------------------------------------
_STATS = [("[S.pdf p.3]", "Gradford (CR 7) Armor Class 15 Hit Points 112 (15d8 + 45) Speed 30 "
                          "STR 20 DEX 20"),
          ("[S.pdf p.4]", "Gradford (CR 10) Armor Class 15 Hit Points 170 (20d8 + 80) Speed 30 "
                          "STR 20 DEX 20")]


def test_nested_statblock_list_cited_on_its_last_line_keeps_every_line():
    text = ("Gradford has two stat blocks:\n\n"
            "- **CR 7**:\n  - Armor Class 15\n  - Hit Points 112 (15d8 + 45)\n"
            "  - STR 20, DEX 20 [S.pdf p.3].\n\n"
            "- **CR 10**:\n  - Armor Class 15\n  - Hit Points 170 (20d8 + 80)\n"
            "  - STR 20, DEX 20 [S.pdf p.4].")
    out = llm.ground_qa(text, _STATS)
    assert out == ("- **CR 7**:\n  - Armor Class 15\n  - Hit Points 112 (15d8 + 45)\n"
                   "  - STR 20, DEX 20 [S.pdf p.3].\n"
                   "- **CR 10**:\n  - Armor Class 15\n  - Hit Points 170 (20d8 + 80)\n"
                   "  - STR 20, DEX 20 [S.pdf p.4].")
    _traceable(out, _STATS)


def test_lines_under_a_cited_heading_inherit_that_heading_not_the_next_one():
    text = ("**CR 7 version [S.pdf p.3]**\n- Armor Class 15\n- Hit Points 112 (15d8 + 45)\n"
            "**CR 10 version [S.pdf p.4]**\n- Armor Class 15\n- Hit Points 170 (20d8 + 80)")
    out = llm.ground_qa(text, _STATS)
    assert out.splitlines() == [
        "**CR 7 version [S.pdf p.3]**", "- Armor Class 15",
        "- Hit Points 112 (15d8 + 45) [S.pdf p.3]",           # the group ends with its own tag
        "**CR 10 version [S.pdf p.4]**", "- Armor Class 15",
        "- Hit Points 170 (20d8 + 80) [S.pdf p.4]"]
    _traceable(out, _STATS)


# --- direction and rendering ---------------------------------------------------------------
_TRAPS = [("[A.pdf p.1]", "Traps are either mechanical or magical in nature. Mechanical traps "
                          "include pits, arrow traps and falling blocks.")]


def test_trailing_uncited_sentence_inherits_the_preceding_citation_and_shows_it():
    out = llm.ground_qa("Traps are either mechanical or magical [A.pdf p.1]. Mechanical traps "
                        "include pits and falling blocks.", _TRAPS)
    assert out == ("Traps are either mechanical or magical [A.pdf p.1]. Mechanical traps "
                   "include pits and falling blocks [A.pdf p.1].")


def test_following_citation_preferred_else_preceding_with_an_explicit_tag():
    sources = [("[A.pdf p.1]", "Grappling uses an Athletics check."),
               ("[B.pdf p.2]", "Shoving pushes a creature 5 feet away.")]
    out = llm.ground_qa("Grappling uses an Athletics check [A.pdf p.1]. A grapple needs an "
                        "Athletics check. Shoving pushes the target 5 feet away [B.pdf p.2].",
                        sources)
    assert out == ("Grappling uses an Athletics check [A.pdf p.1]. A grapple needs an Athletics "
                   "check [A.pdf p.1]. Shoving pushes the target 5 feet away [B.pdf p.2].")
    _traceable(out, sources)


def test_inheritance_stays_inside_the_paragraph():
    sources = [("[A.pdf p.1]", "Grappling uses an Athletics check. Dragons hoard gold and "
                               "treasure.")]
    assert llm.ground_qa("Dragons hoard gold and treasure.\n\nGrappling uses an Athletics check "
                         "[A.pdf p.1].", sources) == "Grappling uses an Athletics check [A.pdf p.1]."
    assert llm.ground_qa("Dragons hoard gold and treasure. Grappling uses an Athletics check "
                         "[A.pdf p.1].", sources) == ("Dragons hoard gold and treasure. Grappling "
                                                      "uses an Athletics check [A.pdf p.1].")


# --- zero-hallucination guards for inherited sentences --------------------------------------
_GRAPPLE = [("[A.pdf p.1]", "Grappling uses an Athletics check. A creature might sustain a "
                            "lingering injury when it takes a critical hit.")]


def test_inherited_sentence_needs_two_thirds_of_its_words_in_the_source():
    sources = [("[A.pdf p.1]", "Short-term madness lasts 1d10 minutes. A dose lasts 1.5 hours.")]
    out = llm.ground_qa("A dose lasts 1.5 hours [A.pdf p.1]. Long-term madness lasts ages.",
                        sources)                              # 2 of 4 words: not enough
    assert out == "A dose lasts 1.5 hours [A.pdf p.1]."


def test_inherited_sentence_with_a_name_the_source_lacks_is_dropped():
    out = llm.ground_qa("A creature might sustain a lingering injury on a critical hit, as "
                        "Mordenkainen notes. Grappling uses an Athletics check [A.pdf p.1].",
                        _GRAPPLE)
    assert out == "Grappling uses an Athletics check [A.pdf p.1]."


def test_short_or_empty_inherited_lines_need_every_word():
    text = ("Grappling options:\n- Athletics bonus\n- Immune to fire\n- No.\n- DC\n"
            "- Grappling uses an Athletics check [A.pdf p.1].")
    assert llm.ground_qa(text, _GRAPPLE) == "- Grappling uses an Athletics check [A.pdf p.1]."


def test_sentence_cited_to_an_unretrieved_source_is_not_rescued_by_a_neighbour():
    out = llm.ground_qa("Grappling uses an Athletics check [Nowhere.pdf p.9]. A creature might "
                        "sustain a lingering injury on a critical hit [A.pdf p.1].", _GRAPPLE)
    assert out == ("A creature might sustain a lingering injury on a critical hit "
                   "[A.pdf p.1].")


def test_a_sources_list_written_by_the_model_is_not_kept_as_a_claim():
    # bulleted tags now attach to the line above; a bare 'Sources:' label backs nothing
    out = llm.ground_qa("Grappling uses an Athletics check [A.pdf p.1].\n\nSources:\n"
                        "- [A.pdf p.1]\n- [A.pdf p.1]", _GRAPPLE)
    assert out == "Grappling uses an Athletics check [A.pdf p.1]."


def test_trailing_refusal_line_is_not_inherited():
    out = llm.ground_qa("Grappling uses an Athletics check [A.pdf p.1].\nNot in your library.",
                        _GRAPPLE)
    assert out == "Grappling uses an Athletics check [A.pdf p.1]."


# --- review round: numbers are whole numbers ---------------------------------------------
def test_inherited_stat_line_with_a_digit_substring_of_the_real_number_is_dropped():
    # 'Hit Points 12' / 'Speed 3' / 'Armor Class 1' only matched inside 112 / 30 / 15
    text = ("**CR 7 version [S.pdf p.3]**\n- Armor Class 15\n- Armor Class 1\n"
            "- Hit Points 12 (15d8 + 45)\n- Speed 3 ft.\n- Speed 30 ft.")
    out = llm.ground_qa(text, _STATS)
    assert out.splitlines() == ["**CR 7 version [S.pdf p.3]**", "- Armor Class 15",
                                "- Speed 30 ft [S.pdf p.3]."]
    _traceable(out, _STATS)


def test_cited_sentence_with_a_digit_substring_of_the_real_number_is_dropped():
    assert llm.ground_qa("Hit Points 12 [S.pdf p.3].", _STATS) == ""
    assert llm.ground_qa("Its Hit Points are 112 [S.pdf p.3].", _STATS) == (
        "Its Hit Points are 112 [S.pdf p.3].")
    # a part of a dice expression is still a whole number of the source: '45' in '15d8 + 45'
    assert llm.ground_qa("It adds 45 to its 15d8 Hit Points [S.pdf p.3].", _STATS) == (
        "It adds 45 to its 15d8 Hit Points [S.pdf p.3].")
    sources = [("[A.pdf p.1]", "A dose lasts 1.5 hours.")]
    assert llm.ground_qa("A dose lasts 5 hours [A.pdf p.1].", sources) == ""


# --- review round: names, denials, abbreviations --------------------------------------------
def test_inherited_sentence_opening_with_an_invented_name_is_dropped():
    sources = [("[A.pdf p.1]", "A fireball deals 8d6 fire damage in a 20-foot radius. "
                               "Grappling uses an Athletics check.")]
    out = llm.ground_qa("Vecna's fireball deals 8d6 fire damage in a 20-foot radius. Grappling "
                        "uses an Athletics check [A.pdf p.1].", sources)
    assert out == "Grappling uses an Athletics check [A.pdf p.1]."
    out = llm.ground_qa("Strahd can freely Dash 3 + its Constitution modifier times. The chase "
                        "ends when one side drops out [DMG.pdf p.252].", _DMG)
    assert out == "The chase ends when one side drops out [DMG.pdf p.252]."


def test_sentence_initial_ordinary_word_is_not_taken_for_a_name():
    # 'Additionally' is a stopword; 'Each' too; 'Finally' is a word the sources write lowercase
    sources = [("[A.pdf p.1]", "Grappling uses an Athletics check. The grapple finally ends "
                               "when the target escapes.")]
    text = ("Finally, the grapple ends when the target escapes. Grappling uses an Athletics "
            "check [A.pdf p.1].")
    assert llm.ground_qa(text, sources) == text


def test_inherited_denial_is_dropped():
    # R6: the mirror of 'Yes, there are rules …' must not survive under the page that has them
    for denial in ("No, there are no rules for lingering injuries in the Dungeon Master's "
                   "Guide.pdf.", "There are no rules for lingering injuries.",
                   "Not a rule: a creature might sustain a lingering injury."):
        out = llm.ground_qa(f"{denial} A creature might sustain a lingering injury on a "
                            "critical hit [Dungeon Master's Guide.pdf p.272].", _LI)
        assert out == ("A creature might sustain a lingering injury on a critical hit "
                       "[Dungeon Master's Guide.pdf p.272]."), denial


def test_inherited_table_header_abbreviation_is_kept_when_the_source_writes_it():
    # v2 R3: the 'DC' column header was dropped while 'Description' was kept
    sources = [("[H.pdf p.70]", "Horror's Intensity DC Description 15 Severe shock. 20 Extreme "
                                "horror.")]
    text = ("Horror's Intensity\nDC\nDescription\nSevere shock.\n15\nExtreme horror.\n"
            "20 [H.pdf p.70].")
    assert llm.ground_qa(text, sources) == text


def test_inherited_abbreviation_the_source_lacks_is_dropped():
    out = llm.ground_qa("**CR 7 version [S.pdf p.3]**\n- DC 15\n- Armor Class 15", _STATS)
    assert out.splitlines() == ["**CR 7 version [S.pdf p.3]**", "- Armor Class 15 [S.pdf p.3]"]


# --- review round: citations are not inflated -------------------------------------------------
_TWO = [("[A.pdf p.1]", "Grappling uses an Athletics check."),
        ("[B.pdf p.9]", "Dragons hoard gold and treasure in their lairs.")]


def test_trailing_sources_list_after_a_blank_line_is_not_the_last_claims_citation():
    for tail in ("\n\n- [A.pdf p.1]\n- [B.pdf p.9]", "\n\n[B.pdf p.9]"):
        out = llm.ground_qa("Grappling uses an Athletics check [A.pdf p.1]." + tail, _TWO)
        assert out == "Grappling uses an Athletics check [A.pdf p.1].", tail
    assert llm.ground_qa("Grappling uses an Athletics check.\n\n[A.pdf p.1]", _TWO) == ""


def test_tag_lines_after_a_lead_in_still_cross_a_blank_line():
    sources = [(f"[S.pdf p.{p}]", f"Gradford (CR {cr}) Armor Class 15") for p, cr in
               ((3, 7), (5, 13))]
    out = llm.ground_qa("Gradford's Armor Class is 15 according to:\n\n- [S.pdf p.5]\n"
                        "- [S.pdf p.3]", sources)
    assert out == "Gradford's Armor Class is 15 according to: [S.pdf p.5] [S.pdf p.3]"


def test_a_tag_whose_source_backs_nothing_in_the_sentence_is_removed():
    out = llm.ground_qa("Grappling uses an Athletics check [A.pdf p.1] [B.pdf p.9].", _TWO)
    assert out == "Grappling uses an Athletics check [A.pdf p.1]."
    out = llm.ground_qa("Grappling uses an Athletics check [B.pdf p.9] [A.pdf p.1].", _TWO)
    assert out == "Grappling uses an Athletics check [A.pdf p.1]."


# --- review round: no orphan markers or headings ---------------------------------------------
_EFFECTS = [("[A.pdf p.1]", "Speed halved. Disadvantage on ability checks.")]


def test_list_marker_stays_with_its_item():
    out = llm.ground_qa("Effects:\n1. Flying speed doubled and wings sprout [A.pdf p.1].\n"
                        "2. Speed halved [A.pdf p.1].", _EFFECTS)
    assert out == "2. Speed halved [A.pdf p.1]."
    out = llm.ground_qa("1. Speed halved.\n2. Disadvantage on ability checks [A.pdf p.1].",
                        _EFFECTS)
    assert out == "1. Speed halved.\n2. Disadvantage on ability checks [A.pdf p.1]."


def test_inherited_heading_with_nothing_kept_under_it_is_dropped():
    assert llm.ground_qa("**Speed**\n- Wings sprout from your back [A.pdf p.1].", _EFFECTS) == ""
    assert llm.ground_qa("**Speed**\n- Speed halved [A.pdf p.1].", _EFFECTS) == (
        "**Speed**\n- Speed halved [A.pdf p.1].")


# --- book names as subjects / headers, 5e abbreviations (8k-window review, R6/R7/N3) ---------
_LI_DMG = ("[Dungeon Master's Guide.pdf p.272]",
        "Lingering injuries: when a creature takes a critical hit or drops to 0 hit points, roll "
        "on the Lingering Injuries table to determine the injury.")
_LI_FF = ("[Fateforge/Players-Guide.pdf p.55]",
       "Wounds: a creature that takes damage over its wound threshold suffers a Wound and gains "
       "a level of exhaustion until the Wound is dressed.")


def test_book_name_as_sentence_subject_stays_with_its_own_sentence():
    text = ("Dungeon Master's Guide.pdf p.272 has rules: roll on the Lingering Injuries table to "
            "determine the injury [Dungeon Master's Guide.pdf p.272]. Fateforge/Players-Guide.pdf "
            "p.55 adds Wounds that give a level of exhaustion until the Wound is dressed "
            "[Fateforge/Players-Guide.pdf p.55].")
    out = llm.ground_qa(text, [_LI_DMG, _LI_FF])
    first, second = llm.sentences(out)
    assert "Fateforge" not in first                      # no stray citation on the DMG sentence
    assert second.startswith("Players-Guide [Fateforge/Players-Guide.pdf p.55] adds") and second.endswith(
        "[Fateforge/Players-Guide.pdf p.55].")


def test_book_header_lines_do_not_cite_the_previous_paragraph():
    text = ("Dungeon Master's Guide.pdf p.272:\n"
            "Roll on the Lingering Injuries table to determine the injury "
            "[Dungeon Master's Guide.pdf p.272].\n"
            "[Fateforge/Players-Guide.pdf p.55]:\n"
            "A Wound gives a level of exhaustion until it is dressed [Fateforge/Players-Guide.pdf p.55].")
    lines = llm.ground_qa(text, [_LI_DMG, _LI_FF]).splitlines()
    assert "Fateforge" not in lines[0] and "Players-Guide" not in lines[0]
    assert lines[-1].startswith("A Wound gives")


def test_5e_abbreviations_match_the_terms_a_statblock_spells_out():
    src = [("[NPC.pdf p.5]", "Gradford Primwell (CR 13)\nMedium Humanoid (Lycanthrope, Wererat)\n"
                             "Armor Class 15\nHit Points 212 (25d8 + 100)\nSpeed 30 ft.\n"
                             "Challenge 13 (10,000 XP)")]
    text = ("Gradford Primwell is a Medium Humanoid with CR 13, AC 15, HP 212 (25d8 + 100) and "
            "Speed 30. His speed is 30 ft [NPC.pdf p.5].")
    assert "AC 15, HP 212" in llm.ground_qa(text, src)


def test_a_tag_that_starts_the_next_sentence_is_not_moved_to_the_previous_one():
    s = llm.sentences("Traps are magical [A.pdf p.1]. [B.pdf p.2] states that pits are common.")
    assert s == ["Traps are magical [A.pdf p.1].", "[B.pdf p.2] states that pits are common."]
