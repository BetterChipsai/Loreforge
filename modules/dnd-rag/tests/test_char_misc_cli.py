"""What the `rag` commands that report through `_emit` print and exit with: version, show,
stats, export, export-all, report and a prune-only ingest, each with and without --json.
The library is the invented one from tests/_api.py."""
from __future__ import annotations

import json
from io import StringIO
from types import SimpleNamespace

import pytest
from rich.console import Console
from typer.testing import CliRunner

import src.cli as cli
from src.config import Config
from src.export.foundry import EXPORTABLE_KINDS, to_foundry_document
from src.index import db
from src.ingest.entities import Entity
from src.ingest.ids import file_slug
from tests._api import BESTIARY, ROADS, library, make_app, serve

WARDEN = "Glutwächter"       # a name outside ASCII: exports keep it as written


@pytest.fixture
def rag(tmp_path, monkeypatch):
    """The library, with `load_config` and both consoles of the CLI pointed at it. The consoles
    are wide enough that nothing wraps, so a printed dict is its repr on one line."""
    lib = library(tmp_path, monkeypatch)
    warden = Entity(id=f"{file_slug(BESTIARY)}-creature-glutwaechter-p9", name=WARDEN,
                    kind="creature", source_pdf=BESTIARY, pages=[9], type="elemental", cr=1.0,
                    raw_span=f"{WARDEN}\nAn invented creature.", body_text="ember warden")
    con = db.connect(lib.cfg.index_dir)
    db.upsert_entity(con, warden)
    con.commit()
    con.close()
    lib.ents[WARDEN] = warden
    out, err = StringIO(), StringIO()
    monkeypatch.setattr(cli, "load_config", lambda: lib.cfg)
    monkeypatch.setattr(cli, "console", Console(file=out, width=10_000, color_system=None))
    monkeypatch.setattr(cli, "err_console", Console(file=err, width=10_000, color_system=None))

    def run(*args: str) -> SimpleNamespace:
        out.seek(0)
        out.truncate()
        err.seek(0)
        err.truncate()
        res = CliRunner().invoke(cli.app, list(args))
        return SimpleNamespace(code=res.exit_code, out=out.getvalue(), err=err.getvalue(),
                               exception=res.exception)

    return SimpleNamespace(cfg=lib.cfg, ents=lib.ents, run=run)


def _line(obj: dict) -> str:
    return repr(obj) + "\n"


def _json_text(obj: dict) -> str:
    return json.dumps(obj, ensure_ascii=False, indent=2) + "\n"


# --- version -------------------------------------------------------------------------------
def _version_info(cfg: Config) -> dict:
    return {"name": "dnd-rag", "version": "0.1.0", "root": str(cfg.root),
            "pdf_dir": str(cfg.pdf_dir), "index_dir": str(cfg.index_dir),
            "models_dir": str(cfg.models_dir), "default_parser": "pymupdf",
            "embedding": "BAAI/bge-m3"}


def test_version_prints_the_info_dict(rag):
    res = rag.run("version")
    assert (res.code, res.out, res.err) == (0, _line(_version_info(rag.cfg)), "")


def test_version_json(rag):
    res = rag.run("version", "--json")
    assert (res.code, res.out, res.err) == (0, _json_text(_version_info(rag.cfg)), "")


# --- show ----------------------------------------------------------------------------------
def test_show_unknown_id_prints_the_status_dict_and_exits_1(rag):
    res = rag.run("show", "does-not-exist")
    assert res.code == 1
    assert res.out == "{'status': 'not_found', 'id': 'does-not-exist'}\n"
    assert res.err == ""


def test_show_unknown_id_json(rag):
    res = rag.run("show", "does-not-exist", "--json")
    assert res.code == 1
    assert res.out == '{\n  "status": "not_found",\n  "id": "does-not-exist"\n}\n'
    assert res.err == ""


def test_show_json_is_the_stored_entity(rag):
    ent = rag.ents["Ash Wyrmling"]
    res = rag.run("show", ent.id, "--json")
    assert res.code == 0 and res.err == ""
    assert json.loads(res.out) == json.loads(ent.model_dump_json())


def test_show_raw_prints_the_span(rag):
    ent = rag.ents["Ember Heart"]
    res = rag.run("show", ent.id, "--raw")
    assert (res.code, res.out, res.err) == (0, "Ember Heart\nAn invented feat.\n", "")


# --- stats ---------------------------------------------------------------------------------
def _stats_info(cfg: Config) -> dict:
    # quirk, pinned for the cleanup; free to fix deliberately:
    # pdf_count counts the PDFs directly in pdf_dir: one of the two books is in a subfolder
    return {"pdf_dir": str(cfg.pdf_dir), "pdf_count": 1, "index_present": True,
            "entities": 7, "by_kind": {"creature": 4, "feat": 1, "table": 2}, "files": 2,
            "needs_review": 1, "passages": 5}


def test_stats_prints_the_counts(rag):
    res = rag.run("stats")
    assert (res.code, res.out, res.err) == (0, _line(_stats_info(rag.cfg)), "")


def test_stats_json(rag):
    res = rag.run("stats", "--json")
    assert (res.code, res.out, res.err) == (0, _json_text(_stats_info(rag.cfg)), "")


def test_stats_without_an_index(rag, tmp_path):
    rag.cfg.paths.pdf_dir, rag.cfg.paths.index_dir = "no-pdfs", "no-index"
    res = rag.run("stats")
    assert res.code == 0 and res.err == ""
    assert res.out == _line({"pdf_dir": str(tmp_path / "no-pdfs"), "pdf_count": 0,
                             "index_present": False})


# --- export --------------------------------------------------------------------------------
def test_export_writes_the_foundry_document(rag, tmp_path):
    ent = rag.ents[WARDEN]
    doc, unmapped = to_foundry_document(ent)
    target = tmp_path / "out" / "warden.json"
    res = rag.run("export", ent.id, "--out", str(target))
    assert res.code == 0 and res.err == ""
    written = target.read_bytes()
    assert written == json.dumps(doc, ensure_ascii=False, indent=2).encode("utf-8")
    assert WARDEN.encode("utf-8") in written and written.startswith(b'{\n  "')
    lines = [f"Exported {WARDEN} ({doc['type']}) → {target}"]
    if unmapped:
        lines.append(f"Unmapped (not fabricated): {', '.join(unmapped)}")
    assert res.out == "\n".join(lines) + "\n"


def test_export_json_reports_the_default_path(rag):
    ent = rag.ents["Ash Wyrmling"]
    doc, unmapped = to_foundry_document(ent)
    target = rag.cfg.reports_dir / "exports" / f"{ent.id}.foundry.json"
    res = rag.run("export", ent.id, "--json")
    assert res.code == 0 and res.err == ""
    assert res.out == _json_text({"exported": str(target), "name": "Ash Wyrmling",
                                  "type": doc["type"], "unmapped_fields": unmapped})
    assert target.read_text(encoding="utf-8") == json.dumps(doc, ensure_ascii=False, indent=2)


@pytest.mark.parametrize("as_json", [False, True])
@pytest.mark.parametrize("with_out", [False, True])
def test_export_of_a_roll_table(rag, tmp_path, as_json, with_out):
    ent = rag.ents["Road Encounters"]
    doc, unmapped = to_foundry_document(ent)
    assert "type" not in doc and unmapped == []     # a RollTable has no type of its own
    target = tmp_path / "out" / "roads.json" if with_out \
        else rag.cfg.reports_dir / "exports" / f"{ent.id}.foundry.json"
    args = ["export", ent.id, *(["--out", str(target)] if with_out else []),
            *(["--json"] if as_json else [])]
    res = rag.run(*args)
    assert res.exception is None
    assert res.code == 0 and res.err == ""
    if as_json:
        assert res.out == _json_text({"exported": str(target), "name": "Road Encounters",
                                      "type": "RollTable", "unmapped_fields": []})
    else:
        assert res.out == f"Exported Road Encounters (RollTable) → {target}\n"
    assert target.read_bytes() == json.dumps(doc, ensure_ascii=False, indent=2).encode("utf-8")


def test_export_writes_what_the_api_serves_for_every_exportable_kind(rag, tmp_path):
    spell = Entity(id=f"{file_slug(BESTIARY)}-spell-ember-veil-p2", name="Ember Veil",
                   kind="spell", source_pdf=BESTIARY, pages=[2], spell_level=1,
                   raw_span="Ember Veil\nAn invented spell.")
    item = Entity(id=f"{file_slug(BESTIARY)}-item-cinder-flask-p3", name="Cinder Flask",
                  kind="item", source_pdf=BESTIARY, pages=[3], item_type="Potion",
                  raw_span="Cinder Flask\nAn invented item.")
    con = db.connect(rag.cfg.index_dir)
    db.upsert_entity(con, spell)
    db.upsert_entity(con, item)
    con.commit()
    con.close()
    exported = [(rag.ents[WARDEN], "npc"), (spell, "spell"), (item, "consumable"),
                (rag.ents["Night Road Encounters"], "RollTable")]
    assert {ent.kind for ent, _ in exported} == EXPORTABLE_KINDS
    with serve(make_app(SimpleNamespace(cfg=rag.cfg))) as client:
        for ent, doc_type in exported:
            target = tmp_path / f"{ent.kind}.json"
            res = rag.run("export", ent.id, "--out", str(target), "--json")
            assert res.exception is None and res.code == 0
            assert json.loads(res.out)["type"] == doc_type
            served = client.get(f"/api/entities/{ent.id}/foundry")
            assert served.status_code == 200
            assert served.content == target.read_bytes()


def test_export_unknown_id(rag):
    res = rag.run("export", "does-not-exist")
    assert (res.code, res.out, res.err) == (
        1, "{'status': 'not_found', 'id': 'does-not-exist'}\n", "")
    res = rag.run("export", "does-not-exist", "--json")
    assert (res.code, res.out, res.err) == (
        1, '{\n  "status": "not_found",\n  "id": "does-not-exist"\n}\n', "")


def test_export_unknown_format(rag):
    ent = rag.ents["Ash Wyrmling"]
    res = rag.run("export", ent.id, "--format", "nope")
    assert (res.code, res.out, res.err) == (
        1, "{'status': 'error', 'message': 'unknown format nope'}\n", "")
    res = rag.run("export", ent.id, "--format", "nope", "--json")
    assert (res.code, res.out, res.err) == (
        1, '{\n  "status": "error",\n  "message": "unknown format nope"\n}\n', "")
    assert not (rag.cfg.reports_dir / "exports").exists()


def test_export_of_a_kind_foundry_has_no_document_for(rag):
    ent = rag.ents["Ember Heart"]
    res = rag.run("export", ent.id)
    assert (res.code, res.out, res.err) == (
        1, "{'status': 'error', 'message': 'feat not exported to Foundry'}\n", "")
    assert not (rag.cfg.reports_dir / "exports").exists()


def test_export_all_unknown_format(rag):
    res = rag.run("export-all", "--format", "nope")
    assert (res.code, res.out, res.err) == (
        1, "{'status': 'error', 'message': 'unknown format nope'}\n", "")
    res = rag.run("export-all", "--format", "nope", "--json")
    assert (res.code, res.out, res.err) == (
        1, '{\n  "status": "error",\n  "message": "unknown format nope"\n}\n', "")


# --- report --------------------------------------------------------------------------------
def test_report_prints_where_it_wrote(rag):
    path = rag.cfg.reports_dir / "needs_review.md"
    res = rag.run("report")
    assert (res.code, res.out, res.err) == (0, _line({"status": "ok", "report": str(path)}), "")
    # quirk, pinned for the cleanup; free to fix deliberately
    assert path.read_text(encoding="utf-8").startswith("# Needs review (1 entities)\n")


def test_report_json(rag):
    path = rag.cfg.reports_dir / "needs_review.md"
    res = rag.run("report", "--json")
    assert (res.code, res.out, res.err) == (0, _json_text({"report": str(path)}), "")


# --- ingest --prune (alone) ----------------------------------------------------------------
def test_prune_only_ingest_with_nothing_to_remove(rag):
    res = rag.run("ingest", "--prune")
    assert (res.code, res.out, res.err) == (0, "{'status': 'ok', 'purged': []}\n", "")
    res = rag.run("ingest", "--prune", "--json")
    assert (res.code, res.out, res.err) == (0, '{\n  "purged": []\n}\n', "")


def test_prune_only_ingest_names_the_removed_book(rag):
    (rag.cfg.pdf_dir / ROADS).unlink()
    res = rag.run("ingest", "--prune")
    assert (res.code, res.out, res.err) == (0, _line({"status": "ok", "purged": [ROADS]}), "")
    res = rag.run("stats", "--json")
    assert json.loads(res.out)["files"] == 1
