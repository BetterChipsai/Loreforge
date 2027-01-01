# Sourcebooks

Sourcebooks lets DMs search their own D&D PDF library from inside Loreforge. Players never see it.

- **Ask** answers rules questions and names the book and page for each point. It also suggests monsters or items that fit a scene, and rolls on the books' random tables. When your group has the [Assistant](Assistant.md), you ask there instead, in the same chat that edits your wiki, and this page links to it.
- **Look up** shows a creature, spell, item or table, with a picture of the page it came from.
- **Library** is where you upload PDFs and watch them being read in.
- **Download for Foundry** exports one entry, or the whole library, as Foundry VTT (dnd5e) documents.

![Asking the library a rules question](images/sourcebooks.png)

It's an optional module. It is off until a DM installs it, and you need a server with room for it (below). Sourcebooks shares its model server (and its language model) with the [Assistant](Assistant.md), so installing one after the other doesn't download the model twice. Sourcebooks always uses the model picked on the Assistant's card (Inkling 2 Mini unless a DM picked another), so the server holds one model. Uninstalling one keeps the shared server while the other uses it.

## Install it

The host doesn't have to set anything up (see [Self-hosting](Self-hosting.md#optional-parts)). A DM installs it from the browser:

1. Open **Game master → Modules** and click **Install Sourcebooks**.
2. Loreforge checks the server first: free disk space, whether there's a GPU, and what's already there to keep.

   ![The check before installing](images/sourcebooks-install.png)

3. Click **Install**. It downloads the service and its models, showing each step. This takes a while the first time, and you can leave the page meanwhile. If a step fails, it says which one and why; installing again carries on from there.

When it's done, **Sourcebooks** appears in the sidebar. Upload your PDFs under **Library**. Each book is read in the background; a scanned book goes through text recognition and can take a while.

## What it needs

- About 45 GB of free disk space for the service and its models, plus room for your PDFs. The language model, Inkling 2 Mini, is about 19 GB of that (Gemma 4 12B about 8 GB, Qwen 4 about 37 GB, Muse Glimmer 1.5 about 19 GB).
- 32 GB of RAM, because the language model takes about 20 GB when it doesn't fit on a GPU.
- An NVIDIA GPU is optional. With 24 GB the whole model fits on it and answers come quickly; a smaller one (8 GB or more) still helps. Without a GPU, answers can take several minutes. Lookups and rolls are quick either way.

## When the model changes

Sourcebooks asks its model server for the Assistant's model. After a DM picks another model, the Sourcebooks page says when that server doesn't have it yet, and answers come straight from the books until it does. Click **Install again** on the Sourcebooks card (or on the Assistant's card, when the Assistant uses the same server) to download it. Once it is there, Loreforge deletes the model it replaced.

## Update it

After an update of Loreforge, the Sourcebooks card may offer **Update module**. Click it to get the new version; your library stays. Until then Sourcebooks sometimes has to pause, and its page says so. If the new version doesn't start, the old one comes back by itself.

## Switch it off, or remove it

**Use Sourcebooks** under **Game master → Modules** switches it off and on. Off, the page and its link disappear for every DM, and the library stays as it is.

**Uninstall** removes the service. Your books and the downloaded models stay unless you tick them.

Your PDFs, the index and every export contain your books in full. They aren't part of Loreforge's backup, so keep your own copy of the PDFs.
