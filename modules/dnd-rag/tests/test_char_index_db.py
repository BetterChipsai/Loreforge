"""What the entity write path of src/index/db.py leaves behind: the rows of entities, aliases
and entities_fts (with their rowids) after upsert_entity and clear_file. Offline, real SQLite."""
from __future__ import annotations

from src.index import db
from src.ingest.entities import Entity


def _ent(eid: str, name: str, source: str, **kw) -> Entity:
    return Entity(id=eid, name=name, kind="creature", source_pdf=source, pages=[1],
                  raw_span=f"{name} lurks in the reeds.", **kw)


def _put(con, ent: Entity) -> None:
    db.upsert_entity(con, ent)
    for alias in ent.aliases:
        db.upsert_alias(con, alias, ent.id, "generated")


def _fts(con) -> list[tuple]:
    return [tuple(r) for r in con.execute(
        "SELECT rowid, entity_id, name FROM entities_fts ORDER BY rowid")]


def _aliases(con) -> list[tuple]:
    return [tuple(r) for r in con.execute(
        "SELECT rowid, norm_alias, alias, entity_id, source FROM aliases ORDER BY rowid")]


def _ids(con) -> list[str]:
    return [r["id"] for r in con.execute("SELECT id FROM entities ORDER BY rowid")]


def _match(con, word: str) -> list[str]:
    return [r[0] for r in con.execute(
        "SELECT entity_id FROM entities_fts WHERE entities_fts MATCH ? ORDER BY rowid", (word,))]


def test_upsert_of_a_known_id_replaces_its_fts_row(tmp_path):
    con = db.connect(tmp_path)
    _put(con, _ent("a", "Mossback Toad", "Fen.pdf"))
    _put(con, _ent("b", "Reed Stalker", "Fen.pdf"))
    assert _fts(con) == [(1, "a", "Mossback Toad"), (2, "b", "Reed Stalker")]

    _put(con, _ent("a", "Mossback Newt", "Fen.pdf"))        # same id, new name
    assert _fts(con) == [(2, "b", "Reed Stalker"), (3, "a", "Mossback Newt")]
    assert _match(con, "toad") == [] and _match(con, "newt") == ["a"]
    assert _match(con, "mossback") == ["a"]                  # one row, not two
    assert _ids(con) == ["b", "a"]                           # INSERT OR REPLACE: a new row

    _put(con, _ent("a", "Mossback Eft", "Fen.pdf"))         # the newest FTS row: its rowid is reused
    assert _fts(con) == [(2, "b", "Reed Stalker"), (3, "a", "Mossback Eft")]


def test_upsert_removes_every_stale_fts_row_of_its_id(tmp_path):
    # FTS rows whose entity row is gone (or doubled) can only come from an older index; an
    # upsert of that id still cleans them up, and leaves other ids' leftovers alone
    con = db.connect(tmp_path)
    for name in ("Old Wisp", "Older Wisp"):
        con.execute("INSERT INTO entities_fts (entity_id,name,aliases,body_text) "
                    "VALUES ('wisp',?,'','')", (name,))
    con.execute("INSERT INTO entities_fts (entity_id,name,aliases,body_text) "
                "VALUES ('husk','Dry Husk','','')")
    _put(con, _ent("wisp", "Marsh Wisp", "Fen.pdf"))
    assert _fts(con) == [(3, "husk", "Dry Husk"), (4, "wisp", "Marsh Wisp")]


def test_fts_row_holds_name_aliases_and_body_or_raw_span(tmp_path):
    con = db.connect(tmp_path)
    _put(con, _ent("a", "Mossback Toad", "Fen.pdf", aliases=["Toad, Mossback", "Bog Hopper"],
                   body_text="It croaks at dusk."))
    _put(con, _ent("b", "Reed Stalker", "Fen.pdf"))          # no body text: the raw span
    rows = [tuple(r) for r in con.execute(
        "SELECT entity_id, name, aliases, body_text FROM entities_fts ORDER BY rowid")]
    assert rows == [("a", "Mossback Toad", "Toad, Mossback Bog Hopper", "It croaks at dusk."),
                    ("b", "Reed Stalker", "", "Reed Stalker lurks in the reeds.")]


def _two_files(con) -> None:
    _put(con, _ent("fen-1", "Mossback Toad", "Fen's Guide.pdf", aliases=["Toad, Mossback"]))
    _put(con, _ent("hill-1", "Crag Goat", "Hills.pdf", aliases=["Goat, Crag"]))
    _put(con, _ent("fen-it's", "Reed Stalker", "Fen's Guide.pdf", aliases=["Stalker, Reed"]))
    _put(con, _ent('fen-"ü"', "Übel Wisp", "Fen's Guide.pdf", aliases=["Wisp, Übel", "Übel"]))
    _put(con, _ent("hill-2", "Scree Hound", "Hills.pdf"))
    db.upsert_alias(con, "Krötchen", "fen-1", "aliases.yaml")
    db.upsert_alias(con, "Geiss", "hill-1", "aliases.yaml")
    con.commit()


def test_clear_file_removes_that_files_entities_aliases_and_fts_rows(tmp_path):
    con = db.connect(tmp_path)
    _two_files(con)
    assert [r[1] for r in _fts(con)] == ["fen-1", "hill-1", "fen-it's", 'fen-"ü"', "hill-2"]
    assert len(_aliases(con)) == 7

    db.clear_file(con, "Fen's Guide.pdf")
    assert _ids(con) == ["hill-1", "hill-2"]
    assert _fts(con) == [(2, "hill-1", "Crag Goat"), (5, "hill-2", "Scree Hound")]
    assert _aliases(con) == [(2, "goat crag", "Goat, Crag", "hill-1", "generated"),
                             (7, "geiss", "Geiss", "hill-1", "aliases.yaml")]
    assert _match(con, "wisp") == [] and _match(con, "goat") == ["hill-1"]

    # what is written next continues after the highest rowid that is left
    _put(con, _ent("fen-9", "Sedge Crab", "Fen's Guide.pdf", aliases=["Crab, Sedge"]))
    assert _fts(con)[-1] == (6, "fen-9", "Sedge Crab")
    assert _aliases(con)[-1] == (8, "crab sedge", "Crab, Sedge", "fen-9", "generated")


def test_clear_file_of_a_file_without_entities_changes_nothing(tmp_path):
    con = db.connect(tmp_path)
    _two_files(con)
    before = (_ids(con), _fts(con), _aliases(con))
    db.clear_file(con, "Nowhere.pdf")
    db.clear_file(con, "")
    assert (_ids(con), _fts(con), _aliases(con)) == before


def test_clear_file_keeps_an_id_that_another_file_took_over(tmp_path):
    # two files producing one id: the later upsert owns the entity row, so clearing the
    # earlier file leaves the id's entity, FTS row and aliases in place
    con = db.connect(tmp_path)
    _put(con, _ent("shared", "Bog Lantern", "Fen.pdf", aliases=["Lantern, Bog"]))
    _put(con, _ent("fen-2", "Reed Stalker", "Fen.pdf", aliases=["Stalker, Reed"]))
    _put(con, _ent("shared", "Hill Lantern", "Hills.pdf", aliases=["Lantern, Hill"]))
    db.clear_file(con, "Fen.pdf")
    assert _ids(con) == ["shared"]
    assert _fts(con) == [(3, "shared", "Hill Lantern")]
    assert [(r[2], r[3]) for r in _aliases(con)] == [("Lantern, Bog", "shared"),
                                                    ("Lantern, Hill", "shared")]
    db.clear_file(con, "Hills.pdf")
    assert _ids(con) == [] and _fts(con) == [] and _aliases(con) == []


def test_clear_file_leaves_rows_that_no_entity_of_the_file_owns(tmp_path):
    con = db.connect(tmp_path)
    _two_files(con)
    con.execute("INSERT INTO entities_fts (entity_id,name,aliases,body_text) "
                "VALUES ('ghost','Lost Row','','')")
    db.upsert_alias(con, "Nobody", "ghost", "aliases.yaml")
    db.clear_file(con, "Fen's Guide.pdf")
    db.clear_file(con, "Hills.pdf")
    assert _fts(con) == [(6, "ghost", "Lost Row")]
    assert _aliases(con) == [(8, "nobody", "Nobody", "ghost", "aliases.yaml")]


# new with the cleanup (not a pin of older behaviour): fails on code before it by design
def test_clear_file_returns_the_ids_it_removed(tmp_path):
    con = db.connect(tmp_path)
    _two_files(con)
    assert db.clear_file(con, "Fen's Guide.pdf") == ["fen-1", "fen-it's", 'fen-"ü"']
    assert db.clear_file(con, "Fen's Guide.pdf") == []          # already gone
    assert db.clear_file(con, "Nowhere.pdf") == []
    assert db.clear_file(con, "Hills.pdf") == ["hill-1", "hill-2"]


# new with the cleanup (not a pin of older behaviour): fails on code before it by design
def test_fts_entity_ids_names_the_ids_that_have_an_fts_row(tmp_path):
    con = db.connect(tmp_path)
    _two_files(con)
    con.execute("INSERT INTO entities_fts (entity_id,name,aliases,body_text) "
                "VALUES ('ghost','Lost Row','','')")              # no entity row, still found
    asked = ["fen-1", "nobody", "fen-it's", 'fen-"ü"', "ghost", "fen-1", "FEN-1", "hill", ""]
    assert db.fts_entity_ids(con, asked) == {"fen-1", "fen-it's", 'fen-"ü"', "ghost"}
    assert db.fts_entity_ids(con, []) == set()
    assert db.fts_entity_ids(con, ["nobody"]) == set()
    db.clear_file(con, "Fen's Guide.pdf")                         # uncommitted deletes count
    assert db.fts_entity_ids(con, asked) == {"ghost"}


# new with the cleanup (not a pin of older behaviour): fails on code before it by design
def test_fts_entity_ids_takes_more_ids_than_one_statement_binds(tmp_path):
    con = db.connect(tmp_path)
    con.executemany("INSERT INTO entities_fts (entity_id,name,aliases,body_text) "
                    "VALUES (?,'Row','','')", [(f"id-{i}",) for i in range(0, 1300, 2)])
    for n in (499, 500, 501, 1000, 1001, 1300):
        asked = [f"id-{i}" for i in range(n)]
        assert db.fts_entity_ids(con, asked) == {f"id-{i}" for i in range(0, n, 2)}, n


# new with the cleanup (not a pin of older behaviour): fails on code before it by design
def test_upsert_told_the_id_has_no_fts_row_writes_the_same_rows(tmp_path):
    plain, told = db.connect(tmp_path / "plain"), db.connect(tmp_path / "told")
    for con in (plain, told):
        _two_files(con)
    new = _ent("fen-9", "Sedge Crab", "Fen's Guide.pdf", body_text="It scuttles.")
    db.upsert_entity(plain, new)
    db.upsert_entity(told, new, fts_stale=False)
    again = _ent("hill-1", "Crag Goat Elder", "Hills.pdf")       # has a row: must say so
    db.upsert_entity(plain, again)
    db.upsert_entity(told, again, fts_stale=True)
    for sql in ("SELECT rowid, * FROM entities_fts ORDER BY rowid",
                "SELECT rowid, * FROM entities ORDER BY rowid"):
        assert [tuple(r) for r in told.execute(sql)] == [tuple(r) for r in plain.execute(sql)]
    assert _fts(told)[-2:] == [(6, "fen-9", "Sedge Crab"), (7, "hill-1", "Crag Goat Elder")]
