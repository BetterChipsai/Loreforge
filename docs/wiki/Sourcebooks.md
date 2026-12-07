# Sourcebooks

Sourcebooks lets DMs search their own D&D PDF library from inside Loreforge. Players never see it.

- **Ask** answers rules questions and names the book and page for each point. It also suggests monsters or items that fit a scene, and rolls on the books' random tables. When your group has the [Assistant](Assistant.md), you ask there instead, in the same chat that edits your wiki, and this page links to it.
- **Look up** shows a creature, spell, item or table, with a picture of the page it came from.
- **Library** is where you upload PDFs and watch them being read in.
- **Download for Foundry** exports one entry, or the whole library, as Foundry VTT (dnd5e) documents.

![Asking the library a rules question](images/sourcebooks.png)

It's an optional module. You need the Loreforge image with Sourcebooks, and a server with room for it (below). Sourcebooks shares its model server (and its language model) with the [Assistant](Assistant.md), so installing one after the other doesn't download the model twice. Uninstalling one keeps the shared server while the other uses it.

## Install it

Once the host has prepared the server (see [Self-hosting](Self-hosting.md#optional-parts)), a DM installs it from the browser:

1. Open **Game master → Modules** and click **Install Sourcebooks**.
2. Loreforge checks the server first: free disk space, whether there's a GPU, and what's already there to keep.

   ![The check before installing](images/sourcebooks-install.png)

3. Click **Install**. It builds the service and downloads its models, showing each step. This takes a while the first time, and you can leave the page meanwhile. If a step fails, it says which one and why; installing again carries on from there.

When it's done, **Sourcebooks** appears in the sidebar. Upload your PDFs under **Library**. Each book is read in the background; a scanned book goes through text recognition and can take a while.

## What it needs

- About 38 GB of free disk space for the service and its models, plus room for your PDFs.
- 16 GB of RAM is a good start.
- An NVIDIA GPU with 8 GB or more is optional. With it, answers take a minute or two; without it they're much slower. Lookups and rolls are quick either way.

## Switch it off, or remove it

**Use Sourcebooks** under **Game master → Modules** switches it off and on. Off, the page and its link disappear for every DM, and the library stays as it is.

**Uninstall** removes the service. Your books and the downloaded models stay unless you tick them.

Your PDFs, the index and every export contain your books in full. They aren't part of Loreforge's backup, so keep your own copy of the PDFs.
