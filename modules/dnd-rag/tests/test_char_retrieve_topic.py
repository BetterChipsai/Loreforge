"""The possessive handling of the light stemmer and of the question-word stoplist, pinned on
the edge cases: curly apostrophes, a bare or doubled 's, and text that ends in a newline."""
from __future__ import annotations

import pytest

from src.retrieve import topic
from src.retrieve.topic import Topic, fts_query, query_words, stem


@pytest.mark.parametrize(("word", "stemmed"), [
    ("wizard's", "wizard"), ("wizard’s", "wizard"), ("Chase's", "chase"), ("IT’S", "it"),
    ("boss's", "boss"), ("queens's", "queen"), ("o'clock's", "o'clock"), ("s's", "s"),
    ("'s", ""), ("'", ""), ("", ""), ("'tis", "tis"), ("dogs'", "dogs"), ("rules'", "rule"),
    ("wizard's's", "wizard'"), ("wizards", "wizard"), ("'sword", "sword"),
    # '$' also matches before one trailing newline: the possessive goes, the newline stays
    # quirk, pinned for the cleanup; free to fix deliberately
    ("x's\n", "x\n"), ("that's\n", "that\n"), ("'s\n", "\n"), ("x's\n\n", "x's\n\n"),
    ("x's ", "x's "),
])
def test_stem_takes_one_possessive_off_the_end(word, stemmed):
    assert stem(word) == stemmed


@pytest.mark.parametrize(("word", "stop"), [
    ("it's", True), ("IT’S", True), ("rules'", True), ("'the'", True), ("The", True),
    ("how's", True), ("what’s", True), ("rule's", True), ("its's", True),
    ("wizard's", False), ("Baron's", False), ("'s", False), ("", False), ("the's's", False),
    # a trailing newline survives the possessive, so the word is not on the list
    # quirk, pinned for the cleanup; free to fix deliberately
    ("it's\n", False), ("that's\n", False),
])
def test_question_filler_is_recognised_with_or_without_a_possessive(word, stop):
    assert topic._is_stop(word) is stop


def test_possessives_in_whole_questions():
    assert query_words("How's the wizard's tower?") == ["wizard's", "tower"]
    assert query_words("the Baron's rules'") == ["Baron's"]
    assert query_words("What's it's rule?") == ["What's", "it's", "rule"]   # all filler: kept
    assert fts_query("How's the wizard's tower?") == '"wizard"* OR "tower"*'
    assert fts_query("who's there") == '"who" OR "who\'s" OR "there"*'
    assert fts_query("What's it's rule?") == '"what" OR "what\'s" OR "it" OR "it\'s" OR "rule"'
    assert Topic("How's the wizard’s tower?").stems == {"wizard", "tower"}
    assert Topic("the wizard’s tower").mentioned_in("Many wizards' towers lean.")
