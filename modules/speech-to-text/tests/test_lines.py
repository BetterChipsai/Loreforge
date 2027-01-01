from src.heard import Word
from src.lines import LONG, lines


def spoken(text, pauses=None, each=300):
    """The words of `text`, each 200 ms long, with longer pauses after some."""
    words, time = [], 1000
    for token in text.split():
        if any(letter.isalnum() for letter in token):
            words.append(Word(token, time, time + 200))
            time += each + (pauses or {}).get(token, 0)
    return lines(text, words, 1000, 30000)


def test_a_line_for_every_sentence_that_can_stand_alone():
    found = spoken(
        "Ja. Gut. Ihr steht vor dem alten Leuchtturm im Regen. „Wer ist da?“, ruft eine Stimme."
    )
    assert [line["text"] for line in found] == [
        "Ja. Gut. Ihr steht vor dem alten Leuchtturm im Regen.",
        "„Wer ist da?“, ruft eine Stimme.",
    ]
    assert (found[0]["start_ms"], found[0]["end_ms"]) == (1000, 1000 + 9 * 300 + 200)
    assert found[1]["start_ms"] == 1000 + 10 * 300


def test_a_german_ordinal_ends_no_sentence():
    found = spoken(
        "Der Leuchtturm an der Küste steht dort seit dem 18. Jahrhundert und brennt. Ja."
    )
    assert [line["text"] for line in found] == [
        "Der Leuchtturm an der Küste steht dort seit dem 18. Jahrhundert und brennt.",
        "Ja.",
    ]
    found = spoken("The lighthouse on the old coast burned down in 1790. Nobody knows why.")
    assert len(found) == 2


def test_a_long_pause_starts_a_line():
    found = spoken("Also gut ich gehe vor", {"gut": 2000})
    assert [line["text"] for line in found] == ["Also gut", "ich gehe vor"]


def test_endless_speech_is_broken_too():
    found = spoken("weiter " * 200)
    assert all(len(line["text"]) <= LONG + 10 for line in found) and len(found) > 3


def test_what_has_no_time_stays_in_its_place():
    found = spoken("Das – naja – war es also, mit dem alten Leuchtturm. – Gut. –")
    assert " ".join(line["text"] for line in found) == (
        "Das – naja – war es also, mit dem alten Leuchtturm. – Gut. –"
    )


def test_without_times_a_piece_is_one_line():
    whole = [{"start_ms": 5, "end_ms": 9, "text": "Wer ist da?"}]
    assert lines(" Wer  ist da? ", [], 5, 9) == whole
    assert lines("Wer ist da?", [Word("Wer", 5, 6), Word("war", 6, 7)], 5, 9) == whole
    assert lines("–", [], 5, 9) == [{"start_ms": 5, "end_ms": 9, "text": "–"}]
    assert lines("  ", [], 5, 9) == []
