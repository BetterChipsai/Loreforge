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
_PURSUIT = [("[Guide.pdf p.188]",
             "A pursuit requires a target and at least one hunter. Any hunters not already in "
             "initiative order must roll initiative. The pursuit ends when one side gives up or "
             "the target hides. A hunter can freely use the Sprint action a number of times "
             "equal to 2 + its Wisdom modifier. Each further Sprint requires a DC 12 Wisdom "
             "check.")]


def test_paragraph_cited_once_keeps_every_supported_sentence():
    text = ("A pursuit requires a target and one hunter. Hunters roll initiative if not already "
            "in initiative order. The pursuit ends when one side gives up or the target hides. "
            "A hunter can freely Sprint 2 + its Wisdom modifier times. Further Sprints require "
            "a DC 12 Wisdom check [Guide.pdf p.188].")
    out = llm.ground_qa(text, _PURSUIT)
    assert out == text                     # the block keeps its single tag at the end
    _traceable(out, _PURSUIT)


def test_inherited_sentence_with_a_number_the_source_lacks_is_dropped():
    out = llm.ground_qa("A hunter can freely Sprint 4 + its Wisdom modifier times. "
                        "The pursuit ends when one side gives up [Guide.pdf p.188].", _PURSUIT)
    assert out == "The pursuit ends when one side gives up [Guide.pdf p.188]."


# --- R2: a list cited once, after its last item ----------------------------------------------
def test_list_cited_after_its_last_item_keeps_the_lead_in_and_items():
    sources = [("[Codex.pdf p.383]", "Blight is measured in six stages. Stage Effect 1st "
                                     "Disadvantage on Charisma checks 2nd Healing halved 3rd "
                                     "Disadvantage on Constitution saving throws 6th Death")]
    text = ("Blight is measured in six stages. Each stage has its own effect:\n"
            "1st Stage: Disadvantage on Charisma checks.\n"
            "2nd Stage: Healing halved.\n"
            "3rd Stage: Disadvantage on Constitution saving throws.\n"
            "4th Stage: Healing doubled and wings sprout.\n"          # not in the source
            "6th Stage: Death. [Codex.pdf p.383]")
    out = llm.ground_qa(text, sources)
    assert out.splitlines() == [
        "Blight is measured in six stages. Each stage has its own effect:",
        "1st Stage: Disadvantage on Charisma checks.",
        "2nd Stage: Healing halved.",
        "3rd Stage: Disadvantage on Constitution saving throws.",
        "6th Stage: Death [Codex.pdf p.383]."]
    _traceable(out, sources)


# --- R3 (low) / R5: an uncited opening sentence -------------------------------------------
def test_uncited_opening_sentence_inherits_the_next_citation():
    sources = [("[Tome.pdf p.365]", "To trip a foe, you spend one of your attacks on a sweep, a "
                                    "special melee attack. Roll a Dexterity (Acrobatics) check "
                                    "opposed by the foe.")]
    text = ("To start a sweep, you spend one of your attacks on a special melee attack. "
            "This needs a Dexterity (Acrobatics) check opposed by the foe [Tome.pdf p.365].")
    assert llm.ground_qa(text, sources) == text


# --- R6: "… in the Realm Keeper's Guide." is the citation, not a claim ----------------------
_FI = [("[Realm Keeper's Guide.pdf p.141]",
        "FESTERING INJURIES. A creature might contract a festering injury when it is cut by a "
        "rusty blade.")]


def test_naming_the_cited_book_does_not_count_against_support():
    text = ("Yes, there are rules for festering injuries in the Realm Keeper's Guide.pdf. A "
            "creature might contract a festering injury from a rusty blade "
            "[Realm Keeper's Guide.pdf p.141].")
    assert llm.ground_qa(text, _FI) == text


def test_unbracketed_on_page_citation_is_repaired():
    out = llm.ground_qa("According to the Realm Keeper's Guide.pdf on page 141, a creature "
                        "might contract a festering injury from a rusty blade.", _FI)
    assert out == ("According to the [Realm Keeper's Guide.pdf p.141], a creature might "
                   "contract a festering injury from a rusty blade.")


# --- N1: tags as list items under the claim ------------------------------------------------
def test_bulleted_tag_lines_attach_to_the_claim_above():
    sources = [(f"[S.pdf p.{p}]", f"Osric (CR {cr}) Armor Class 16") for p, cr in
               ((3, 7), (4, 10), (5, 13))]
    text = ("The Armor Class of Osric is 16 according to these sources:\n"
            "- [S.pdf p.5]\n* [S.pdf p.3]\n1. [S.pdf p.4]")
    assert llm.ground_qa(text, sources) == (
        "The Armor Class of Osric is 16 according to these sources: [S.pdf p.5] "
        "[S.pdf p.3] [S.pdf p.4]")


def test_bulleted_tag_lines_alone_are_still_dropped():
    assert llm.ground_qa("- [S.pdf p.5]\n- [S.pdf p.3]", [("[S.pdf p.5]", "x"),
                                                         ("[S.pdf p.3]", "y")]) == ""


# --- N3: statblock lines under per-version headings ----------------------------------------
_STATS = [("[S.pdf p.3]", "Osric (CR 7) Armor Class 16 Hit Points 117 (18d8 + 36) Speed 30 "
                          "STR 18 DEX 16"),
          ("[S.pdf p.4]", "Osric (CR 10) Armor Class 16 Hit Points 162 (20d8 + 72) Speed 30 "
                          "STR 18 DEX 16")]


def test_nested_statblock_list_cited_on_its_last_line_keeps_every_line():
    text = ("Osric has two stat blocks:\n\n"
            "- **CR 7**:\n  - Armor Class 16\n  - Hit Points 117 (18d8 + 36)\n"
            "  - STR 18, DEX 16 [S.pdf p.3].\n\n"
            "- **CR 10**:\n  - Armor Class 16\n  - Hit Points 162 (20d8 + 72)\n"
            "  - STR 18, DEX 16 [S.pdf p.4].")
    out = llm.ground_qa(text, _STATS)
    assert out == ("- **CR 7**:\n  - Armor Class 16\n  - Hit Points 117 (18d8 + 36)\n"
                   "  - STR 18, DEX 16 [S.pdf p.3].\n"
                   "- **CR 10**:\n  - Armor Class 16\n  - Hit Points 162 (20d8 + 72)\n"
                   "  - STR 18, DEX 16 [S.pdf p.4].")
    _traceable(out, _STATS)


def test_lines_under_a_cited_heading_inherit_that_heading_not_the_next_one():
    text = ("**CR 7 version [S.pdf p.3]**\n- Armor Class 16\n- Hit Points 117 (18d8 + 36)\n"
            "**CR 10 version [S.pdf p.4]**\n- Armor Class 16\n- Hit Points 162 (20d8 + 72)")
    out = llm.ground_qa(text, _STATS)
    assert out.splitlines() == [
        "**CR 7 version [S.pdf p.3]**", "- Armor Class 16",
        "- Hit Points 117 (18d8 + 36) [S.pdf p.3]",           # the group ends with its own tag
        "**CR 10 version [S.pdf p.4]**", "- Armor Class 16",
        "- Hit Points 162 (20d8 + 72) [S.pdf p.4]"]
    _traceable(out, _STATS)


# --- direction and rendering ---------------------------------------------------------------
_SNARES = [("[A.pdf p.1]", "Snares are either woven or forged in nature. Forged snares include "
                           "jaws, spikes and falling nets.")]


def test_trailing_uncited_sentence_inherits_the_preceding_citation_and_shows_it():
    out = llm.ground_qa("Snares are either woven or forged [A.pdf p.1]. Forged snares include "
                        "jaws and falling nets.", _SNARES)
    assert out == ("Snares are either woven or forged [A.pdf p.1]. Forged snares include jaws "
                   "and falling nets [A.pdf p.1].")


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
_GRAPPLE = [("[A.pdf p.1]", "Grappling uses an Athletics check. A creature might contract a "
                            "festering injury when it is cut by a rusty blade.")]


def test_inherited_sentence_needs_two_thirds_of_its_words_in_the_source():
    sources = [("[A.pdf p.1]", "Short-term starfever lasts 1d10 minutes. A dose lasts 1.5 hours.")]
    out = llm.ground_qa("A dose lasts 1.5 hours [A.pdf p.1]. Long-term starfever lasts ages.",
                        sources)                              # 2 of 4 words: not enough
    assert out == "A dose lasts 1.5 hours [A.pdf p.1]."


def test_inherited_sentence_with_a_name_the_source_lacks_is_dropped():
    out = llm.ground_qa("A creature might contract a festering injury from a rusty blade, as "
                        "Halvard notes. Grappling uses an Athletics check [A.pdf p.1].",
                        _GRAPPLE)
    assert out == "Grappling uses an Athletics check [A.pdf p.1]."


def test_short_or_empty_inherited_lines_need_every_word():
    text = ("Grappling options:\n- Athletics bonus\n- Immune to fire\n- No.\n- DC\n"
            "- Grappling uses an Athletics check [A.pdf p.1].")
    assert llm.ground_qa(text, _GRAPPLE) == "- Grappling uses an Athletics check [A.pdf p.1]."


def test_sentence_cited_to_an_unretrieved_source_is_not_rescued_by_a_neighbour():
    out = llm.ground_qa("Grappling uses an Athletics check [Nowhere.pdf p.9]. A creature might "
                        "contract a festering injury from a rusty blade [A.pdf p.1].", _GRAPPLE)
    assert out == ("A creature might contract a festering injury from a rusty blade "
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
    # 'Hit Points 11' / 'Speed 3' / 'Armor Class 1' only matched inside 117 / 30 / 16
    text = ("**CR 7 version [S.pdf p.3]**\n- Armor Class 16\n- Armor Class 1\n"
            "- Hit Points 11 (18d8 + 36)\n- Speed 3 ft.\n- Speed 30 ft.")
    out = llm.ground_qa(text, _STATS)
    assert out.splitlines() == ["**CR 7 version [S.pdf p.3]**", "- Armor Class 16",
                                "- Speed 30 ft [S.pdf p.3]."]
    _traceable(out, _STATS)


def test_cited_sentence_with_a_digit_substring_of_the_real_number_is_dropped():
    assert llm.ground_qa("Hit Points 11 [S.pdf p.3].", _STATS) == ""
    assert llm.ground_qa("Its Hit Points are 117 [S.pdf p.3].", _STATS) == (
        "Its Hit Points are 117 [S.pdf p.3].")
    # a part of a dice expression is still a whole number of the source: '36' in '18d8 + 36'
    assert llm.ground_qa("It adds 36 to its 18d8 Hit Points [S.pdf p.3].", _STATS) == (
        "It adds 36 to its 18d8 Hit Points [S.pdf p.3].")
    sources = [("[A.pdf p.1]", "A dose lasts 1.5 hours.")]
    assert llm.ground_qa("A dose lasts 5 hours [A.pdf p.1].", sources) == ""


# --- review round: names, denials, abbreviations --------------------------------------------
def test_inherited_sentence_opening_with_an_invented_name_is_dropped():
    sources = [("[A.pdf p.1]", "A fireball deals 8d6 fire damage in a 20-foot radius. "
                               "Grappling uses an Athletics check.")]
    out = llm.ground_qa("Ostrander's fireball deals 8d6 fire damage in a 20-foot radius. "
                        "Grappling uses an Athletics check [A.pdf p.1].", sources)
    assert out == "Grappling uses an Athletics check [A.pdf p.1]."
    out = llm.ground_qa("Malvek can freely Sprint 2 + its Wisdom modifier times. The pursuit "
                        "ends when one side gives up [Guide.pdf p.188].", _PURSUIT)
    assert out == "The pursuit ends when one side gives up [Guide.pdf p.188]."


def test_sentence_initial_ordinary_word_is_not_taken_for_a_name():
    # 'Additionally' is a stopword; 'Each' too; 'Finally' is a word the sources write lowercase
    sources = [("[A.pdf p.1]", "Grappling uses an Athletics check. The grapple finally ends "
                               "when the target escapes.")]
    text = ("Finally, the grapple ends when the target escapes. Grappling uses an Athletics "
            "check [A.pdf p.1].")
    assert llm.ground_qa(text, sources) == text


def test_inherited_denial_is_dropped():
    # R6: the mirror of 'Yes, there are rules …' must not survive under the page that has them
    for denial in ("No, there are no rules for festering injuries in the Realm Keeper's "
                   "Guide.pdf.", "There are no rules for festering injuries.",
                   "Not a rule: a creature might contract a festering injury."):
        out = llm.ground_qa(f"{denial} A creature might contract a festering injury from a "
                            "rusty blade [Realm Keeper's Guide.pdf p.141].", _FI)
        assert out == ("A creature might contract a festering injury from a rusty blade "
                       "[Realm Keeper's Guide.pdf p.141]."), denial


def test_inherited_table_header_abbreviation_is_kept_when_the_source_writes_it():
    # v2 R3: the 'DC' column header was dropped while 'Description' was kept
    sources = [("[H.pdf p.70]", "Terror's Grip DC Description 15 Sudden fright. 20 Utter "
                                "dread.")]
    text = ("Terror's Grip\nDC\nDescription\nSudden fright.\n15\nUtter dread.\n"
            "20 [H.pdf p.70].")
    assert llm.ground_qa(text, sources) == text


def test_inherited_abbreviation_the_source_lacks_is_dropped():
    out = llm.ground_qa("**CR 7 version [S.pdf p.3]**\n- DC 16\n- Armor Class 16", _STATS)
    assert out.splitlines() == ["**CR 7 version [S.pdf p.3]**", "- Armor Class 16 [S.pdf p.3]"]


# --- review round: citations are not inflated -------------------------------------------------
_TWO = [("[A.pdf p.1]", "Grappling uses an Athletics check."),
        ("[B.pdf p.9]", "Dragons hoard gold and treasure in their lairs.")]


def test_trailing_sources_list_after_a_blank_line_is_not_the_last_claims_citation():
    for tail in ("\n\n- [A.pdf p.1]\n- [B.pdf p.9]", "\n\n[B.pdf p.9]"):
        out = llm.ground_qa("Grappling uses an Athletics check [A.pdf p.1]." + tail, _TWO)
        assert out == "Grappling uses an Athletics check [A.pdf p.1].", tail
    assert llm.ground_qa("Grappling uses an Athletics check.\n\n[A.pdf p.1]", _TWO) == ""


def test_tag_lines_after_a_lead_in_still_cross_a_blank_line():
    sources = [(f"[S.pdf p.{p}]", f"Osric (CR {cr}) Armor Class 16") for p, cr in
               ((3, 7), (5, 13))]
    out = llm.ground_qa("Osric's Armor Class is 16 according to:\n\n- [S.pdf p.5]\n"
                        "- [S.pdf p.3]", sources)
    assert out == "Osric's Armor Class is 16 according to: [S.pdf p.5] [S.pdf p.3]"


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
_FI_GUIDE = ("[Realm Keeper's Guide.pdf p.141]",
             "Festering injuries: when a creature is cut by a rusty blade or drops to 0 hit "
             "points, consult the Festering Injuries table to pick the injury.")
_SCARS = ("[Ironvale/Players-Guide.pdf p.55]",
          "Scars: a creature that takes damage over its scar threshold suffers a Scar and gains "
          "a level of exhaustion until the Scar is tended.")


def test_book_name_as_sentence_subject_stays_with_its_own_sentence():
    text = ("Realm Keeper's Guide.pdf p.141 has rules: consult the Festering Injuries table to "
            "pick the injury [Realm Keeper's Guide.pdf p.141]. Ironvale/Players-Guide.pdf "
            "p.55 adds Scars that give a level of exhaustion until the Scar is tended "
            "[Ironvale/Players-Guide.pdf p.55].")
    out = llm.ground_qa(text, [_FI_GUIDE, _SCARS])
    first, second = llm.sentences(out)
    assert "Ironvale" not in first                       # no stray citation on the first sentence
    assert second.startswith("Players-Guide [Ironvale/Players-Guide.pdf p.55] adds") and second.endswith(
        "[Ironvale/Players-Guide.pdf p.55].")


def test_book_header_lines_do_not_cite_the_previous_paragraph():
    text = ("Realm Keeper's Guide.pdf p.141:\n"
            "Consult the Festering Injuries table to pick the injury "
            "[Realm Keeper's Guide.pdf p.141].\n"
            "[Ironvale/Players-Guide.pdf p.55]:\n"
            "A Scar gives a level of exhaustion until it is tended [Ironvale/Players-Guide.pdf p.55].")
    lines = llm.ground_qa(text, [_FI_GUIDE, _SCARS]).splitlines()
    assert "Ironvale" not in lines[0] and "Players-Guide" not in lines[0]
    assert lines[-1].startswith("A Scar gives")


def test_5e_abbreviations_match_the_terms_a_statblock_spells_out():
    src = [("[NPC.pdf p.5]", "Osric Vellmane (CR 13)\nMedium Humanoid (Lycanthrope, Werewolf)\n"
                             "Armor Class 17\nHit Points 216 (24d8 + 108)\nSpeed 30 ft.\n"
                             "Challenge 13 (10,000 XP)")]
    text = ("Osric Vellmane is a Medium Humanoid with CR 13, AC 17, HP 216 (24d8 + 108) and "
            "Speed 30. His speed is 30 ft [NPC.pdf p.5].")
    assert "AC 17, HP 216" in llm.ground_qa(text, src)


def test_a_tag_that_starts_the_next_sentence_is_not_moved_to_the_previous_one():
    s = llm.sentences("Traps are magical [A.pdf p.1]. [B.pdf p.2] states that pits are common.")
    assert s == ["Traps are magical [A.pdf p.1].", "[B.pdf p.2] states that pits are common."]
