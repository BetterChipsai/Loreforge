"""Suggestion evidence and the honesty of what reaches the user: feature-name type evidence
(head / adjective / plural / other-type rules), the requested type phrase predicated of the
creature, weak evidence shown apart from a match, reason support in the entry's own text (and
type claims the creature evidences), deterministic additions that never bring in needs_review
entries / unrollable tables / entries without evidence, the caveat on such picks, the flagged
listing when nothing else evidences the request, the subject-word gate, the roll-plan cache,
and kind-set pool composition. Offline — synthetic entities with chosen cosines, a fake vector
store, LLM stubbed. Each named regression replays a confirmed live defect (S1-S5, T1) or a
review finding.
"""
from __future__ import annotations

from src.answer import suggest as S
from src.index import db
from src.ingest.entities import Entity, TableRow
from tests.test_suggest_pool import _creature, _other, _pool, _setup, _stub_llm, _v


def _table(id_: str, name: str, texts: list[str], *, keys: list[int] | None = None,
           die: str | None = None, needs_review: bool = False, page: int = 4) -> Entity:
    keys = keys or list(range(1, len(texts) + 1))
    rows = [TableRow(lo=k, hi=k, text=t) for k, t in zip(keys, texts, strict=True)]
    return Entity(id=id_, name=name, kind="table", source_pdf=f"{id_}.pdf", pages=[page],
                  die=die or f"1d{len(texts)}", rows=rows, needs_review=needs_review,
                  raw_span="\n".join(f"{r.lo}  {r.text}" for r in rows),
                  body_text=name + ". " + " ".join(r.text for r in rows))


def _ids(pool) -> dict[str, int]:
    return {s.entity.id: k for k, s in enumerate(pool, 1)}


# --- S4: Cormoran — a living giant whose ghost is only lore ---------------------------
_LORE = ("Giant Ghosts of the Coast. Storytellers might have a good story of a boulder-island "
         "where a giant was slain by a local hero and its ghost haunts the rocks till this day.")


def _cormoran() -> Entity:
    return _creature("cor", "Cormoran", "giant", cr=5.0,
                     traits=("Loyal Spouse", "Heavy Rocker", "Giant Ghosts of the Coast"),
                     actions=("Multiattack", "Greatclub", "Giant Boulder (2 actions)"),
                     body="This coarse giant is 18 feet tall. Greatclub. Melee Weapon Attack. "
                          + _LORE)


def _skeleton() -> Entity:
    return _creature("sgs", "Stone Giant Skeleton", "undead", cr=5.0,
                     body="The bones of a stone giant, raised to fight again.")


def test_lore_feature_is_no_type_evidence_cormoran():
    # regression S4: the lore heading 'Giant Ghosts of the Coast' (stored as a trait) was medium
    # undead evidence, so a living Huge giant counted as an undead giant
    cor = _cormoran()
    assert S._evidence(cor, "undead") == ("weak", "text “Ghosts”")
    assert S._tier(cor, ["undead", "giant"], ("undead", "giant")) == 2
    assert S._tier(_skeleton(), ["undead", "giant"], ("undead", "giant")) == 1


def test_wild_shape_form_is_no_type_evidence_wildsea_hag():
    # regression S1: 'Wild Shape (Dragon Turtle)' made a fey sea hag a fey dragon
    hag = _creature("hag", "Wildsea Hag (Granny)", "fey (sea hag)", cr=14.0,
                    actions=("Bite", "Claw", "Wild Shape (Dragon Turtle)"),
                    body="Wild Shape (Dragon Turtle). The hag transforms into a mutated sea "
                         "beast; its scores become that of a Dragon Turtle.")
    assert S._evidence(hag, "dragon") == ("weak", "text “Dragon”")
    assert S._tier(hag, ["fey", "dragon"], ("fey", "dragon")) == 2


def test_feature_name_rule_head_adjective_plural_other_type():
    hit = S._feature_hit
    # an adjective form modifying the head names the creature's own nature
    assert hit("Fey Ancestry", "fey", True)
    assert hit("Undead Fortitude", "undead", True)
    assert hit("Draconic Senses", "dragon", True)
    # not adjectives that mostly say what a feature deals or is made of: on the live index they
    # made monks elementals ('Elemental Strike'), cultists fiends ('Infernal Blast'), merfolk
    # fiends ('Abyssal Trident attack …') and a wisteria dragon a plant ('Fungal Presence')
    assert not hit("Elemental Strike", "elemental", True)
    assert not hit("Infernal Blast", "fiend", True)
    assert not hit("Abyssal Trident attack against an adjacent target", "fiend", True)
    assert not hit("Fungal Presence", "plant", True)
    assert not hit("Elemental Plane of Fire through a ritual", "elemental", True)
    # a singular noun form as the head, when the type field names no other type
    assert hit("Swarm", "swarm", S._other_type("beast", "swarm"))   # swarm is a form
    assert hit("Vampire", "undead", S._other_type(None, "undead"))
    assert not hit("Tiny Vampire", "undead", S._other_type("fiend (demon)", "undead"))
    # noun adjuncts, parentheticals, prepositional objects, plurals, cut sentences, acts-on
    assert not hit("Wild Shape (Dragon Turtle)", "dragon", False)
    assert not hit("Giant Strength", "giant", False)
    assert not hit("Animal Friend", "beast", False)
    assert not hit("Friend of the Fey", "fey", False)
    assert not hit("Giant Ghosts of the Coast", "undead", False)
    assert not hit("Its type becomes construct", "construct", False)
    assert not hit("Virelle may release a swarm of moths", "swarm", False)
    assert not hit("Turn Undead", "undead", False)
    assert S._other_type("fey (sea hag)", "dragon") and not S._other_type("demon", "undead")


def test_header_counts_only_entries_evidencing_every_type(tmp_path, monkeypatch):
    # regression S4: 'Here are 2 (2 match all of: undead, giant)' counted Cormoran, and its
    # reason 'A giant ghost …' was shown; now its own evidence line replaces it
    cfg, idx = _setup(tmp_path, [
        (_skeleton(), _v(0.593)),
        (_cormoran(), _v(0.53, 2)),
        (_creature("fg", "Frost Giant", "giant"), _v(0.56, 3)),
    ])
    pos = _ids(_pool(cfg, idx, "an undead giant for a boss fight"))
    _stub_llm(monkeypatch, {"picks": [
        {"i": pos["sgs"], "reason": "It is a stone giant skeleton, fitting both the undead and "
                                    "giant criteria."},
        {"i": pos["cor"], "reason": "A giant ghost with traits indicating it fits both the "
                                    "giant and undead categories."}]})
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "an undead giant for a boss fight")
    assert [(s.entity.id, s.reason) for s in res.suggestions] == [
        ("sgs", "It is a stone giant skeleton, fitting both the undead and giant criteria."),
        ("cor", "Matches: giant (type); mentioned only in its text: undead (“Ghosts”)")]
    assert res.reply == "Here are 2 from your library (1 matches all of: undead, giant):"


def test_partial_match_below_the_floor_never_enters_the_pool(tmp_path):
    # the live Cormoran sat at 0.517, under the 0.52 floor: only a full match may be relaxed
    cfg, idx = _setup(tmp_path, [(_skeleton(), _v(0.593)), (_cormoran(), _v(0.517, 2))])
    assert [s.entity.id for s in _pool(cfg, idx, "an undead giant")] == ["sgs"]


# --- S1: the requested type phrase in the creature's own text -------------------------
def _minstyglow(needs_review: bool = False) -> Entity:
    stats = ("MINSTYGLOW DRAKE\nSmall dragon\nArmor Class: 15\nInnate Spellcasting: 1/day each: "
             "Blur, Faerie Fire\nBite. Melee Weapon Attack.")
    lore = ("Minstyglow Drake\nThe Minstyglow Drake is a small, fey dragon, its \nscales "
            "shimmering with vibrant greens. They form strong bonds with fey creatures.")
    return Entity(id="md", name="MINSTYGLOW DRAKE", kind="creature", type="dragon",
                  size="Small", cr=3.0, source_pdf="Arcane.pdf", pages=[33],
                  needs_review=needs_review, raw_span=stats + "\n" + lore,
                  body_text=stats)                  # the lore lies beyond the embedded head


def test_type_phrase_predicated_of_the_creature_is_strong_evidence():
    md = _minstyglow()
    assert S._evidence(md, "fey") == ("weak", "text “Faerie”")          # without the phrase
    assert S._evidence(md, "fey", ("fey", "dragon")) == \
        ("strong", "text “is a small, fey dragon”")
    assert S._tier(md, ["fey", "dragon"], ("fey", "dragon")) == 0
    # not predicated of the creature: a transformation, or a phrase modifying another noun
    seed = _creature("sb", "Elementalwyrm Seed Bearer", "dragon",
                     body="For Druids: Elder Elemental Form - Transform into an ancient "
                          "elemental dragon with enhanced stats.")
    assert S._evidence(seed, "elemental", ("elemental", "dragon"))[0] == "weak"
    tree = _creature("gt", "Great Tree of Corruption", "plant and undead",
                     body="The great tree's body is home for countless insect and undead animal "
                          "swarms.")
    assert S._evidence(tree, "beast", ("undead", "beast"))[0] == "weak"
    thrall = _creature("th", "Thrall", "beast", body="Description This tiny fey beast looks like "
                                                     "a hedgehog with a squirrel's tail.")
    assert S._evidence(thrall, "fey", ("fey", "beast")) == \
        ("strong", "text “This tiny fey beast”")


def test_type_phrase_must_describe_the_creature_itself():
    # review: a negated phrase, or one predicated of something the creature has, made it tier 0
    for body in ("This drake is not a fey dragon, despite its looks.",
                 "Its mount is a fey dragon named Glim.",
                 "The hag's familiar was a fey dragon.",
                 "The hag is a fey dragon's oldest friend."):
        hag = _creature("ch", "Cave Hag", "fey", body=body)
        assert S._evidence(hag, "dragon", ("fey", "dragon"))[0] == "weak", body
        assert S._tier(hag, ["fey", "dragon"], ("fey", "dragon")) == 2, body
    ok = _creature("gl", "Glim", "fey", body="Glim was a fey dragon long ago. Its mount is a fey "
                                             "dragon too.")
    assert S._evidence(ok, "dragon", ("fey", "dragon")) == ("strong", "text “was a fey dragon”")


def test_type_phrase_from_the_request():
    assert S._type_phrase("a fey dragon", None, ["fey", "dragon"]) == ["fey", "dragon"]
    assert S._type_phrase("an undead fey-dragon", None, ["undead", "fey", "dragon"]) == \
        ["undead", "fey", "dragon"]
    assert S._type_phrase("a dragon that is undead", None, ["dragon", "undead"]) == []
    assert S._type_phrase("fey, dragon", None, ["fey", "dragon"]) == []
    assert S._local_facets("suggest a fey dragon")["phrase"] == ["fey", "dragon"]
    assert "phrase" not in S._local_facets("dragons and giants")         # alternatives
    assert "phrase" not in S._local_facets("treasure for an undead dragon hoard")  # no creature


def test_fey_dragon_reaches_the_user_minstyglow(tmp_path, monkeypatch):
    # regression S1: the MINSTYGLOW DRAKE ('a small, fey dragon') never reached the pool, and a
    # sea hag whose Wild Shape is a Dragon Turtle was backfilled as a fey dragon instead
    hag = _creature("hag", "Wildsea Hag (Granny)", "fey (sea hag)",
                    actions=("Wild Shape (Dragon Turtle)",), body="scores of a Dragon Turtle")
    lump = _creature("lp", "LUMIDRAKE Pup", "fey")
    lump.needs_review = True                                    # core statblock fields unparsed
    cw, w = (_creature(i, n, "dragon", traits=("Fey Ancestry",))
             for i, n in (("cw", "Corrupted Wisteria Dragon"), ("w", "Wisteria Dragon")))
    cw.size = w.size = "Huge"
    cfg, idx = _setup(tmp_path, [
        (cw, _v(0.537)),
        (w, _v(0.516, 2)),
        (hag, _v(0.5207, 3)),
        (lump, _v(0.478, 4)),
        (_minstyglow(), _v(0.4945, 5)),                        # under the floor: relaxed
        (_creature("pd", "Peony Dragon", "dragon"), _v(0.573, 6)),
    ])
    pool = _pool(cfg, idx, "a fey dragon")
    assert [(s.entity.id, s.tier, s.relaxed) for s in pool[:4]] == \
        [("md", 0, True), ("cw", 1, False), ("w", 1, True), ("lp", 1, True)]
    pos = _ids(pool)
    calls = _stub_llm(monkeypatch, {"picks": [
        {"i": pos["cw"], "reason": "Corrupted Wisteria Dragon is a Huge dragon with Fey "
                                   "Ancestry trait"},
        {"i": pos["w"], "reason": "Wisteria Dragon is a Huge dragon with Fey Ancestry trait"}]})
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "suggest a fey dragon for my party")
    assert [(s.entity.id, s.reason) for s in res.suggestions] == [
        ("cw", "Corrupted Wisteria Dragon is a Huge dragon with Fey Ancestry trait"),
        ("w", "Wisteria Dragon is a Huge dragon with Fey Ancestry trait"),
        ("md", "Matches: fey (text “is a small, fey dragon”), dragon (type)")]
    assert res.reply == "Here are 3 from your library (3 match all of: fey, dragon):"
    prompt = calls[-1][1]                                       # what the selector was shown
    assert "    Matches: fey (text “is a small, fey dragon”), dragon (type)" in prompt
    assert "    Matches: fey (type); mentioned only in its text: dragon (“Dragon”)" in prompt


def test_needs_review_pick_carries_a_note(tmp_path, monkeypatch):
    cfg, idx = _setup(tmp_path, [(_minstyglow(needs_review=True), _v(0.60))])
    _stub_llm(monkeypatch, {"picks": [{"i": 1, "reason": "a small fey dragon"}]})
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "a fey dragon")
    assert res.suggestions[0].reason == \
        "a small fey dragon. Note: flagged for review at extraction — check the cited page."
    assert res.reply == "Here is 1 from your library (1 matches all of: fey, dragon):"


def test_only_flagged_matches_are_listed_as_flagged_not_denied(tmp_path, monkeypatch):
    # review: with every evidencing entry flagged, the turn said 'No close fit in your library.'
    # though the library holds the match; it is listed under a header that says it is flagged
    cfg, idx = _setup(tmp_path, [(_minstyglow(needs_review=True), _v(0.60))])
    for picks in ({"picks": []}, None):                         # judged nothing / LLM down
        _stub_llm(monkeypatch, picks)
        res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "a fey dragon")
        assert [(s.entity.id, s.flagged, s.reason) for s in res.suggestions] == [
            ("md", True, "Matches: fey (text “is a small, fey dragon”), dragon (type). Note: "
                         "flagged for review at extraction — check the cited page.")]
        assert res.reply == ("Only flagged match in your library — check it against the cited "
                             "page (1 matches all of: fey, dragon):")
    # a subclass request whose only named match is flagged (live: 'a druid subclass')
    subs = [_other(f"s{k}", "Subclass", "subclass", body="Choose a path.") for k in range(3)]
    druid = _other("dr", "Druid: Circle of Sands", "subclass", body="A druid circle.")
    for e in (*subs, druid):
        e.needs_review = True
    cfg, idx = _setup(tmp_path / "b", [(subs[0], _v(0.57)), (subs[1], _v(0.565, 2)),
                                       (druid, _v(0.56, 3)), (subs[2], _v(0.55, 4))])
    _stub_llm(monkeypatch, None)
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "a druid subclass")
    assert [(s.entity.id, s.reason) for s in res.suggestions] == [
        ("dr", "Matches: druid (name). Note: flagged for review at extraction — check the cited "
               "page.")]
    assert res.reply == "Only flagged match in your library — check it against the cited page:"
    # an unflagged match is listed plainly, never mixed with flagged ones
    subs[2].needs_review = False
    db.upsert_entity(idx.con, subs[2])
    idx.con.commit()
    idx.recall = [subs[0], subs[1], druid, subs[2]]
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "a subclass")
    assert [(s.entity.id, s.flagged) for s in res.suggestions] == [("s2", False)]
    assert res.reply == "Here is 1 from your library:"


# --- reasons must be supported by the entry's own text --------------------------------
_OGRE_ROWS = ["Angry goblin in a bag; unstable and hostile to any non-goblins",
              "Burlap sack with the corpse of a halfling covered in bite marks",
              "Tattered bag of bones belonging to dwarves, elves, and halflings",
              "Filthy hide wraps held together by worn leather straps"]


def test_unsupported_reasons_are_cut():
    # S4: 'giant ghost' for a living giant
    assert S._safe_reason("A giant ghost with traits indicating it fits both the giant and "
                          "undead categories.", _cormoran()) == ""
    # S3: the cave fit comes from the request, the entry never mentions caves
    spider = _creature("te", "Giant Spider CR 1 (200xp)", "monstrosity",
                       body="Spider Climb. Web Sense. Web Walker. Bite. Melee Weapon Attack. "
                            "Three spiders wait in the forest canopy above the road.")
    for reason in ("This entry matches the request for a giant spider with detailed combat "
                   "stats suitable for a challenging encounter in a cave.",
                   "This entry matches the request for a giant spider that fits well in a cave "
                   "setting with climbing and web abilities."):
        assert S._safe_reason(reason, spider) == "", reason
    # S5: an ogre's loot read as items from a goblin, fitting goblin loot
    ogre = _table("og", "OGRE", _OGRE_ROWS)
    assert S._safe_reason("Includes items from an angry goblin and corpses of victims, fitting "
                          "goblin encounter loot.", ogre) == ""


def test_supported_reasons_survive():
    assert S._safe_reason("It is a stone giant skeleton, fitting both the undead and giant "
                          "criteria.", _skeleton()) == \
        "It is a stone giant skeleton, fitting both the undead and giant criteria."
    rumours = _table("tr", "TAVERN RUMOURS", [
        "An experienced warrior warns a local priest of a group of masked thieves.",
        "A runaway princess was guided back to safety by a strange black mist."])
    reason = "It includes a rumor about masked thieves encountered by an experienced warrior."
    assert S._safe_reason(reason, rumours) == reason            # 'rumor' ~ 'RUMOURS'
    # sentence by sentence: the supported one stays
    assert S._safe_reason("A strange black mist guides a runaway princess. It suits a cave "
                          "crawl in deep tunnels underground.", rumours) == \
        "A strange black mist guides a runaway princess."
    assert S._safe_reason("Fits the theme.", rumours) == "Fits the theme."   # claims nothing
    # a short claim with one of its two words in the entry's text, as ground_qa allows
    assert S._safe_reason("A fey creature.", _creature("sy", "Sylph", "fey")) == "A fey creature."


def _spider() -> Entity:
    return _creature("te", "Giant Spider CR 1 (200xp)", "monstrosity",
                     body="Spider Climb. Web Sense. Web Walker. Bite. Melee Weapon Attack. "
                          "Three spiders wait in the forest canopy above the road.")


def test_short_unsupported_reasons_are_cut():
    # review: a sentence under three content words skipped the support check, so short versions
    # of the S3 cave fabrication reached the user; ground_qa needs at least one word supported
    for reason in ("Perfect for a cave.", "Lurks in caves.", "A cave predator.",
                   "Ideal for cave lairs.", "Great for dark tunnels."):
        assert S._safe_reason(reason, _spider()) == "", reason
    assert S._safe_reason("Undead brute.", _cormoran()) == ""


def test_type_claims_need_the_creatures_own_evidence_giant_ghost():
    # review: the task's wording of the S4 reason passed the lexical share on Cormoran (giant and
    # 'Ghosts' are both in its lore); a type the request asks about needs statblock evidence
    claim = S._claim_types("an undead giant for a boss fight", ["undead", "giant"])
    assert claim == {"undead", "giant"}
    for reason in ("A giant ghost that fits the undead category.", "An undead giant."):
        assert S._safe_reason(reason, _cormoran(), claim) == "", reason
    assert S._safe_reason("A coarse giant, 18 feet tall.", _cormoran(), claim) == \
        "A coarse giant, 18 feet tall."
    assert S._safe_reason("A stone giant skeleton raised to fight again.", _skeleton(), claim) == \
        "A stone giant skeleton raised to fight again."
    # 'ghost' names undead in the request too: 'a giant ghost' asks about both
    assert S._claim_types("a giant ghost", ["giant"]) == {"giant", "undead"}
    assert S._safe_reason("A giant ghost that fits the undead category.", _cormoran(),
                          S._claim_types("a giant ghost", ["giant"])) == ""
    # a type the request does not ask about: a mention in the creature's text is enough for
    # what it does ('commands undead'), none at all is a fabricated type
    necro = _creature("nc", "Necromancer", "humanoid", body="She commands undead servants.")
    assert S._safe_reason("She commands undead servants.", necro) == \
        "She commands undead servants."
    red = _creature("rd", "Red Dragon", "dragon", body="A greedy red dragon of the mountains.")
    assert S._safe_reason("An undead red dragon of the mountains.", red) == ""


def test_type_word_stacked_on_a_type_word_is_a_claim_giant_ghost():
    # review: for a request that doesn't ask about undead ('a giant for a boss fight'), 'A giant
    # ghost' still passed on Cormoran — its lore says 'Ghosts' and the word wasn't claimed. A
    # type word stacked on another type word names the creature's kind: statblock evidence only
    for claim in ({"giant"}, frozenset()):
        for reason in ("A giant ghost.", "A ghostly undead giant.",
                       "A giant ghost haunting the coast."):
            assert S._safe_reason(reason, _cormoran(), frozenset(claim)) == "", (claim, reason)
        # what its lore says of it — not stacked on a type word — is no claim about its kind
        assert S._safe_reason("Its ghost haunts the rocks till this day.", _cormoran(),
                              frozenset(claim)) == "Its ghost haunts the rocks till this day."
    # a creature whose statblock evidences both types keeps its compound ('stone giant skeleton':
    # giant from its name, undead from its type)
    assert S._safe_reason("An undead giant raised to fight again.", _skeleton()) == \
        "An undead giant raised to fight again."
    # the cost, on the safe side: a compound the text only mentions is cut too (the entry's
    # evidence line stands in)
    necro = _creature("nc", "Necromancer", "humanoid", body="He raises undead giants.")
    assert S._safe_reason("He raises undead giants.", necro) == ""


def test_claim_types_leave_out_a_noun_adjunct_the_library_uses(tmp_path):
    # 'giant' in 'a giant spider' is a size word there (the library's Giant Spider is a beast)
    cfg, idx = _setup(tmp_path, [(_creature("gs", "Giant Spider", "beast"), _v(0.6))])
    assert S._claim_types("a giant spider for a cave", [], idx.con) == frozenset()
    assert S._claim_types("a giant ghost", ["giant"], idx.con) == {"giant", "undead"}


def test_weak_evidence_is_no_match_in_prompt_or_card_shadow(tmp_path, monkeypatch):
    # review: Shadow's 'giant' comes from a neighbouring statblock ('The giant octopus …'); the
    # prompt called it a match and the LLM's 'An undead giant shadow' was shown
    shadow = _creature("sh", "Shadow", "undead", body="a new shadow rises from the corpse. "
                                                      "Unyielding. The giant octopus has advantage")
    cfg, idx = _setup(tmp_path, [(_skeleton(), _v(0.593)), (shadow, _v(0.57, 2))])
    pos = _ids(_pool(cfg, idx, "an undead giant for a boss fight"))
    calls = _stub_llm(monkeypatch, {"picks": [
        {"i": pos["sgs"], "reason": "It is a stone giant skeleton, fitting both the undead and "
                                    "giant criteria."},
        {"i": pos["sh"], "reason": "An undead giant shadow, fitting both the undead and giant "
                                   "criteria."}]})
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "an undead giant for a boss fight")
    assert "    Matches: undead (type); mentioned only in its text: giant (“giant”)" in \
        calls[-1][1]
    assert [(s.entity.id, s.reason) for s in res.suggestions] == [
        ("sgs", "It is a stone giant skeleton, fitting both the undead and giant criteria."),
        ("sh", "Matches: undead (type); mentioned only in its text: giant (“giant”)")]
    assert res.reply == "Here are 2 from your library (1 matches all of: undead, giant):"
    assert "'mentioned only in its text' or 'no evidence for' is NOT matched" in calls[-1][0]


# --- S2 / T1: deterministic additions never bring in a table that can't be rolled ----
def _rumour_library(tmp_path):
    location = _table("loc", "Location", [
        "On its surface, Beginner's Luck is a mildly fancy tavern targeted at travellers",
        "and adventurers with coin to spare. However,", "the second floor hides a gambling den",
        "catering to wealthy patrons", "Background", "When William Chaucer accomplished",
        "his dream of opening an inn", "despite whispered Page rumours"],
        keys=[46, 57, 61, 65, 71, 79, 87, 91], die="1d100", needs_review=True)
    d101 = _table("t101", "Tavern (1d101)",
                  [f"A tavern patron number {k} drinks." for k in range(1, 102)], die="1d101")
    return _setup(tmp_path, [
        (_table("tr1", "TAVERN RUMOURS", ["Masked thieves rob the tavern cellar.",
                                          "A priest hides a relic."]), _v(0.6455)),
        (_table("tr2", "TAVERN RUMOURS", ["A princess is lost in the jungle.",
                                          "A black mist rises."]), _v(0.6095, 2)),
        (location, _v(0.6061, 3)),
        (d101, _v(0.6029, 4)),
        (_table("ts", "TOWN SQUARE RUMOURS", ["The tavern keeper owes the guild money.",
                                              "The mayor is a doppelganger."]), _v(0.5930, 5)),
    ])


def test_top_up_skips_needs_review_and_unrollable_tables_location(tmp_path, monkeypatch):
    # regression S2/T1: the top-up added 'Location', a needs_review pseudo-table of index page
    # numbers (only 8% of a d100 recovered); 'Tavern (1d101)' is no die anyone rolls either
    cfg, idx = _rumour_library(tmp_path)
    _stub_llm(monkeypatch, {"picks": [{"i": 1, "reason": "Masked thieves rob the tavern."},
                                      {"i": 2, "reason": "A princess is lost in the jungle."}]})
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "give me a random tavern rumor")
    assert [(s.entity.id, s.reason) for s in res.suggestions] == [
        ("tr1", "Masked thieves rob the tavern."), ("tr2", "A princess is lost in the jungle."),
        ("ts", "Matches: tavern (text), rumor (name)")]
    _stub_llm(monkeypatch, None)                                # LLM down: retrieval-only
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "give me a random tavern rumor")
    assert [s.entity.id for s in res.suggestions] == ["tr1", "tr2", "ts"]


def test_picked_unrollable_table_carries_its_roll_plan_note(tmp_path, monkeypatch):
    cfg, idx = _rumour_library(tmp_path)
    pos = _ids(_pool(cfg, idx, "a random tavern rumor"))
    _stub_llm(monkeypatch, {"picks": [{"i": pos["loc"], "reason": "A tavern with rumours."},
                                      {"i": pos["t101"]}]})
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "a random tavern rumor")
    got = {s.entity.id: s.reason for s in res.suggestions}
    assert got["loc"] == ("A tavern with rumours. Note: this table can't be rolled faithfully — "
                          "only 8% of the 1d100 results were recovered (rows 46–91); check the "
                          "cited page.")
    assert got["t101"] == ("Matches: tavern (name). Note: this table can't be rolled faithfully "
                           "— its rows run 1–101, which no standard die covers; check the cited "
                           "page.")


def test_fragmented_table_is_never_added_and_noted_when_picked(tmp_path, monkeypatch):
    long = "a wandering merchant offers to trade a rusted lantern for a story about"
    frag = _table("fr", "Road Rumours", [long, "the old king's tomb.", long, "the drowned bell.",
                                         "A wolf howls.", "Rain falls."])
    cfg, idx = _setup(tmp_path, [(frag, _v(0.62)),
                                 (_table("ok", "Road Rumours II", ["A cart breaks down.",
                                                                   "A bard sings."]),
                                  _v(0.55, 2))])
    _stub_llm(monkeypatch, {"picks": []})
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "road rumours table")
    assert [s.entity.id for s in res.suggestions] == ["ok"]
    _stub_llm(monkeypatch, {"picks": [{"i": 1, "reason": "A wandering merchant offers a trade."}]})
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "road rumours table")
    assert res.suggestions[0].reason.endswith(
        "Note: this table can't be rolled faithfully — its rows were extracted split at line "
        "breaks; check the cited page.")


def test_roll_plans_are_cached_until_the_database_changes(tmp_path, monkeypatch):
    # review: every turn re-planned the same big-book loot tables (~0.5 s each)
    cfg, idx = _rumour_library(tmp_path)
    calls: list[str] = []
    real = S.build_plan
    monkeypatch.setattr(S, "build_plan", lambda con, e: calls.append(e.id) or real(con, e))
    _stub_llm(monkeypatch, None)
    S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "give me a random tavern rumor")
    first = len(calls)
    assert first
    S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "give me a random tavern rumor")
    assert len(calls) == first                                  # nothing planned again
    db.upsert_entity(idx.con, _table("new", "Dock Rumours", ["A ship sinks.", "A gull talks."]))
    idx.con.commit()
    S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "give me a random tavern rumor")
    assert len(calls) == 2 * first                              # the library changed


def test_planner_failure_is_never_added_and_noted_without_a_verdict(tmp_path, monkeypatch):
    # review: a planner error was reported as 'can't be rolled faithfully', which isn't known
    cfg, idx = _rumour_library(tmp_path)

    def boom(con, e):
        raise RuntimeError("planner bug")

    monkeypatch.setattr(S, "build_plan", boom)
    _stub_llm(monkeypatch, {"picks": [{"i": 1, "reason": "Masked thieves rob the tavern."}]})
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "give me a random tavern rumor")
    assert [(s.entity.id, s.reason) for s in res.suggestions] == [
        ("tr1", "Masked thieves rob the tavern. Note: this table's rows could not be checked — "
                "see the cited page.")]
    assert S._plan_cache(idx.con) == {}                         # a failure is not remembered
    assert S._plan_cache(None) == {}                            # no connection: per turn only


# --- S5: kind-set pool composition + evidence for the request ------------------------
def _goblin_loot_library(tmp_path):
    return _setup(tmp_path, [
        (_table("rot", "the underside of a rotten log",
                ["A ghastly grey fungi.", "A bright red toad.", "Squirmy worms.",
                 "Rusty arrowheads.", "A lost pouch of jewellery.", "A scroll tube."]),
         _v(0.5933)),
        (_table("mim", "GARGANTUAN MIMIC", ["A sticky chest.", "Teeth.", "Gold teeth.",
                                            "A saddle."]), _v(0.5926, 2)),
        (_other("i85", "85", "item", body="Wondrous item, rare. Wizzie was a little gnome who "
                                          "hated goblins and made boom-stones."), _v(0.5924, 3)),
        (_table("lb", "Loot the Body (1d4)", ["Lint.", "A button.", "A coin.", "A key."]),
         _v(0.5877, 4)),
        (_table("og", "OGRE", _OGRE_ROWS), _v(0.5723, 5)),
        (_table("bag", "the goblin shaman's bag",
                ["A Goblin Stink Bag.", "Gurzag's Good Gunk.", "A map to the lost Goblin city.",
                 "A bone rattle."]), _v(0.5425, 6)),
        (_creature("gob", "Goblin", "humanoid (goblinoid)"), _v(0.5453, 7)),
    ])


def test_loot_for_an_encounter_asks_for_loot_not_creatures():
    assert S._local_facets("loot for a goblin encounter")["kinds"] == {"item", "table"}
    assert S._local_facets("an encounter for a goblin hoard")["kinds"] == {"creature", "table"}
    assert S._local_facets("a goblin boss with loot")["kinds"] == {"creature", "item", "table"}


def test_kind_set_pool_keeps_the_subject_match_goblin_shamans_bag(tmp_path):
    # regression S5: the goblin shaman's bag (0.5425) was in recall but cut from the pool by
    # generic loot tables the kind word made cosine-closer
    cfg, idx = _goblin_loot_library(tmp_path)
    cfg.suggest.pool_k = 4
    pool = _pool(cfg, idx, "loot for a goblin encounter")
    assert [s.entity.id for s in pool] == ["bag", "rot", "mim", "i85"]
    # a single-kind request keeps pure cosine order
    assert [s.entity.id for s in _pool(cfg, idx, "a goblin table")][:2] == ["rot", "mim"]


def test_top_up_needs_evidence_for_the_request_rotten_log(tmp_path, monkeypatch):
    # regression S5: the top-up added 'the underside of a rotten log' (no goblin anywhere) with
    # an empty reason, and the OGRE card misread an ogre's loot as goblin loot
    cfg, idx = _goblin_loot_library(tmp_path)
    pos = _ids(_pool(cfg, idx, "loot for a goblin encounter"))
    _stub_llm(monkeypatch, {"picks": [
        {"i": pos["i85"], "reason": "Wondrous item related to goblins fits as loot for a goblin "
                                    "encounter."},
        {"i": pos["og"], "reason": "Includes items from an angry goblin and corpses of victims, "
                                   "fitting goblin encounter loot."}]})
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "loot for a goblin encounter")
    assert [(s.entity.id, s.reason) for s in res.suggestions] == [
        ("i85", "Wondrous item related to goblins fits as loot for a goblin encounter."),
        ("og", "Matches: goblin (text)"),
        ("bag", "Matches: goblin (name)")]


def test_subject_words_are_evidence_only_where_the_pool_names_them(tmp_path, monkeypatch):
    # a mood word no entry uses ('spooky'), or one an entry only mentions in passing, can't
    # tell on-topic entries apart: the kind facet + floor stand (each card says what it holds)
    cfg, idx = _setup(tmp_path, [(_other("bell", "Haunted Bell", "item"), _v(0.60)),
                                 (_other("lamp", "Grave Lamp", "item"), _v(0.58, 2))])
    _stub_llm(monkeypatch, {"picks": []})
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "spooky magic items")
    assert [(s.entity.id, s.reason) for s in res.suggestions] == [("bell", ""), ("lamp", "")]
    cfg, idx = _setup(tmp_path / "b", [
        (_other("bell", "Haunted Bell", "item"), _v(0.60)),
        (_other("lamp", "Grave Lamp", "item", body="A spooky green flame."), _v(0.58, 2))])
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "spooky magic items")
    assert [(s.entity.id, s.reason) for s in res.suggestions] == \
        [("bell", ""), ("lamp", "Matches: spooky (text)")]
    # once an entry is NAMED for the word, a top-up entry must show it (name or text)
    cfg, idx = _setup(tmp_path / "c", [
        (_other("bell", "Haunted Bell", "item"), _v(0.60)),
        (_other("lamp", "Grave Lamp", "item", body="A spooky green flame."), _v(0.58, 2)),
        (_other("doll", "Spooky Doll", "item"), _v(0.56, 3))])
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "spooky magic items")
    assert [(s.entity.id, s.reason) for s in res.suggestions] == \
        [("lamp", "Matches: spooky (text)"), ("doll", "Matches: spooky (name)")]


def _road_library(tmp_path, road_named: bool):
    traits = _table("sc", "Suggested Characteristics",
                    ["I never stray from the road.", "I trust no one.", "I sing.", "I lie."])
    ents = [(_table("re", "Random Encounters", ["2d4 wolves", "A merchant caravan",
                                                "A broken wagon", "Bandits"]), _v(0.605)),
            (_table("we", "Wandering Encounters", ["An owlbear", "A troll", "Goblins",
                                                   "A lost child"]), _v(0.592, 2)),
            (_table("bo", "Bonds", ["My family.", "My mentor.", "My ship.", "My oath."]),
             _v(0.543, 3)),
            (traits, _v(0.541, 4))]
    if road_named:
        ents.append((_table("rd", "Road Hazards", ["A washed-out bridge.", "Deep mud.",
                                                   "A fallen tree.", "Fog."]), _v(0.53, 5)))
    return _setup(tmp_path, ents)


def test_incidental_mention_never_displaces_on_topic_entries_road(tmp_path, monkeypatch):
    # review: a background-traits table whose one row mentions 'road' turned 'a random encounter
    # on the road' strict, so it displaced 'Random Encounters' (cos 0.605) — with the LLM down
    # it was the only card
    cfg, idx = _road_library(tmp_path, road_named=False)
    _stub_llm(monkeypatch, None)
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "a random encounter on the road")
    assert [(s.entity.id, s.reason) for s in res.suggestions] == [
        ("re", "Matches: encounter (name)"), ("we", "Matches: encounter (name)"), ("bo", ""),
        ("sc", "Matches: road (text)")]
    # with an entry named for the road the gate is on, and a table named for the kind asked for
    # ('… Encounters') still evidences the request; one with neither ('Bonds') does not
    cfg, idx = _road_library(tmp_path / "b", road_named=True)
    _stub_llm(monkeypatch, {"picks": [{"i": 1, "reason": "A washed-out bridge or deep mud."}]})
    res = S.suggest_turn(cfg, idx, S.ChatSession(id="t"), "a random encounter on the road")
    assert [(s.entity.id, s.reason) for s in res.suggestions] == [
        ("rd", "A washed-out bridge or deep mud."), ("re", "Matches: encounter (name)"),
        ("we", "Matches: encounter (name)")]
    assert S._kind_terms("loot for a goblin encounter") == [("loot", "loot")]
    assert S._kind_terms("a random encounter on the road") == [("encounter", "encounter")]


def test_request_terms_and_word_folding():
    assert S._request_terms("loot for a goblin encounter") == [("goblin", "goblin")]
    assert [w for w, _ in S._request_terms("a random tavern rumor")] == ["tavern", "rumor"]
    assert [w for w, _ in S._request_terms("the perfect boss for my party")] == []
    assert "rumor" in S._words("TAVERN RUMOURS") and "shaman" in S._words("the shaman's bag")
