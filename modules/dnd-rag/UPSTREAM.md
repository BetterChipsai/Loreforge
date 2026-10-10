# Upstream

This directory is an adapted copy of the standalone DnD RAG. Loreforge runs it as the optional Sourcebooks module (ADR-133).

| | |
|---|---|
| Source | https://github.com/BetterChipsai/dnd-rag (local checkout `C:\Users\phase\Desktop\DnD RAG`) |
| Commit | `03652b4138a629043e31a2c08a10a5019ead083a` (`feat(chat): 8k LLM window covering more books per answer`) |
| Imported | 2026-10-10, all 110 tracked files, no history |
| Command | `git -C "<dnd-rag checkout>" archive --format=tar --prefix=modules/dnd-rag/ 03652b4 \| tar -x -f -` |

The original stays a separate, standalone project. Changes here don't flow back, and changes there don't flow in automatically.

## Licence

The original declares MIT in `pyproject.toml` and ships no LICENSE file. The author relicensed this copy as AGPL-3.0-or-later along with the rest of Loreforge (see the repository's `LICENSE`).

## Changes from the original

The import commit is the unchanged snapshot plus this file. Every adaptation after it is listed here.
