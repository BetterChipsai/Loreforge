"""Makes the lines of a transcript from the words the model heard."""

import re

from src.heard import Word

# A sentence ends here, if its line is long enough to stand alone. "18." doesn't end one: in German
# it is "the 18th".
_SENTENCE = re.compile(r"([?!…]|(?<!\b\d)(?<!\b\d\d)\.)[\"'“”»«)]*$")
SHORT = 40
LONG = 300
# A pause that starts a new line, in milliseconds.
PAUSE = 1500


def lines(text: str, words: list[Word], start_ms: int, end_ms: int) -> list[dict]:
    """The lines of one piece of the recording, from `start_ms` to `end_ms`. `words` are those of
    `text` the model could time, in order. Without a time for them, the piece is one line."""
    tokens = text.split()
    if not tokens:
        return []
    timed = _timed(tokens, words)
    if timed is None:
        return [{"start_ms": start_ms, "end_ms": end_ms, "text": " ".join(tokens)}]
    found: list[dict] = []
    line: list[str] = []
    begin = end = None
    for token, word in timed:
        written = " ".join(line)
        pause = word is not None and end is not None and word.start_ms - end > PAUSE
        sentence = len(written) >= SHORT and _SENTENCE.search(written) is not None
        if line and begin is not None and (pause or sentence or len(written) >= LONG):
            found.append({"start_ms": begin, "end_ms": end, "text": written})
            line, begin = [], None
        line.append(token)
        if word is not None:
            begin = word.start_ms if begin is None else begin
            end = word.end_ms
    if begin is None:
        # Only a dash or the like is left, which has no time.
        found[-1]["text"] += " " + " ".join(line)
    else:
        found.append({"start_ms": begin, "end_ms": end, "text": " ".join(line)})
    return found


def _timed(tokens: list[str], words: list[Word]) -> list[tuple[str, Word | None]] | None:
    """Each token with its time, or `None` if the words are others than those of the text."""
    if not words:
        return None
    rest = iter(words)
    word = next(rest, None)
    pairs: list[tuple[str, Word | None]] = []
    for token in tokens:
        if word is not None and token == word.text:
            pairs.append((token, word))
            word = next(rest, None)
        else:
            pairs.append((token, None))
    return pairs if word is None else None
