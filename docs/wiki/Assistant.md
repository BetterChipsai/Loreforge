# Assistant

The Assistant is a chat that answers questions about your wiki: who someone is, what happened last session, how places connect. Players and DMs both can use it. It appears as **Assistant** in the sidebar once a model is set up and a DM has switched the Assistant on (see [Set up the Assistant](#set-up-the-assistant)).

![A player asks the Assistant about an NPC](images/assistant-player.png)

## What it knows

The Assistant looks things up in the wiki as the person asking. A player's Assistant knows only what that player can see, and a hidden page doesn't exist for it. It looks things up again for every answer, so hiding a page takes effect at once. The lines above the answer show what it looked up, and the pages and maps it names in its answer are links. A page you can't see, or one hidden later, shows as plain words.

It sticks to your campaign and its game, rules and dice included. It turns down homework, code and general questions, and it won't solve your riddles for players.

## Your chats are private

A chat belongs to the person who started it. Nobody else can open it, DMs included. **New chat** starts a fresh one, and the bin icon deletes one. Chats are kept in server backups.

Where your text goes depends on where the model runs: see [Where the model runs](#where-the-model-runs). By default it is a server your group controls, and Loreforge sends your text nowhere else. If a DM turns on the cloud model, the chat page says so in a line under the message box.

## Where the model runs

The Assistant needs a language model. There are two kinds, and a DM picks them under **Game master → Modules → Assistant**.

- **A model on your server.** Your text stays on your network. A DM installs one with a click (where the module manager runs, which it does by default), or enters the address of another computer in your network that runs Ollama, or the host points Loreforge at one (`OLLAMA_URL`). The one installed with a click is shared with [Sourcebooks](Sourcebooks.md).
- **The Claude API (cloud).** Off until a DM turns it on, with the DM's own API key. Then every Assistant chat goes to Anthropic outside your network: what each person types, and the wiki text the Assistant looks up for them, including what a DM can see. DM suggestions on pages and the pages the [Plothole finder](#plothole-finder) reads go there too. Players are told on the chat page. Anthropic's terms and your own Anthropic account apply. Rulebook text from Sourcebooks stays on your server unless the DM also ticks a separate box for it.

## Set up the Assistant

This is for DMs. Open **Game master → Modules** and find the **Assistant** card.

1. **Pick the model.** Under **Model**, choose one and save:
   - **Inkling 2 Mini** (recommended): about 19 GB to download, needs about 20 GB of memory.
   - **Gemma 4 12B**: about 8 GB, needs about 10 GB. The fastest, and the one for a smaller GPU or no GPU.
   - **Qwen 4 35B-A3B**: about 37 GB, needs about 40 GB.

   "Memory" means GPU memory, or RAM for what doesn't fit on the GPU. DM suggestions and [Sourcebooks](Sourcebooks.md) use the same model. Updates of Loreforge can add models to the list or retire one; if yours is retired, the card asks you to pick another.

   ![Picking the model on the Assistant card](images/assistant-model.png)

2. **A model on your server, installed for you.** If the card shows **Install the model server**, click it. If it says Loreforge can't reach the module manager, the host has to run `docker compose up -d --build` once (or has turned the manager off with `MODULE_MANAGER_SCALE=0`). If the message stays after that, the card's second command shows the logs that say why. Loreforge checks the disk space and the GPU first, uses the model server Sourcebooks already runs if there is one (with the models it has), downloads the model you picked only if it is missing, and shows each step. After you pick another model, save and click **Install again**: once the new model is downloaded, Loreforge deletes the one it replaced, so it doesn't take up space. It keeps anything the host downloaded by hand, so switching back means downloading again. When it is done the Assistant is on. **Uninstall** keeps the model server while Sourcebooks still uses it. The job leaves the Assistant as it was when you started it, except that a working install switches it on. If the Assistant was on, powered by the cloud model, it keeps answering on the cloud during the job and after it, whatever the result; the card still shows what went wrong. If it was off, nothing goes to the cloud during the job, and it stays off after a failed install or an uninstall. If the server restarts during a job, the Assistant stays off until the job ends. If the card shows a command instead, your server's model server is too old for the Assistant, and the host runs that command once ([Self-hosting](Self-hosting.md#optional-parts) says how).

   ![The check before installing the model server](images/assistant-install.png)

3. **A model server on another computer.** Under **Where the model runs**, choose **On another computer in your network** and enter its IP address, such as `192.168.1.50` (add `:port` if Ollama doesn't use 11434), then save. That computer must run Ollama and accept connections from your network; the host sets that up ([Self-hosting](Self-hosting.md#optional-parts)). The card shows whether it answers and whether the model is there; if not, it shows the command to run on that computer. Loreforge installs and deletes nothing there. Sourcebooks stays on your server with the same model; its card offers **Install again** if that model isn't there. What people ask the Assistant, and the wiki text it reads for them, goes to that computer.
4. **A model server the host set up.** If the host set `OLLAMA_URL`, the card says so and shows whether the server answers, its version and whether the model is downloaded. There are no install buttons then. If the model is missing, the card shows the command to download it.
5. **The cloud model.** In **Cloud model**, read the warning, paste your API key and save it. The key is stored on the server in a file, shown only as its last four characters, and is not in backups. **Test key** checks that Anthropic accepts the key and the model without spending anything. Then turn on **Use the Claude API**: you tick a box to confirm that chats, DM suggestions and Plothole finder checks are processed by Anthropic, and only then does anything go out. You can also set the model, a daily limit of tokens for the whole server, and whether rulebook text may go. Turning it off, or removing the key, stops running answers at once; so does unticking the rulebook box or lowering the daily limit. Changing the model does not.
6. **The switch.** **Use the Assistant** turns the whole Assistant on or off for everyone. Off, the link is gone and no chat reaches any model; chats are kept, and a cloud answer that is running ends. The model stays set up for parts of Loreforge that use one without the chat, such as DM suggestions. Turning on the cloud model does not turn the Assistant on by itself, and the confirm window says whether it is on now.

The cloud model never takes over by itself. The Assistant does not fall back from your own server to the cloud, or the other way round, when one fails: the card says what is wrong.

## What it can do for a DM

In your own view (not while viewing as a player) the Assistant can also change the wiki for you: create and edit pages, sheet fields, tags and relationships, put pins and areas on maps, move pages to the trash, restore an earlier revision, and list what is still hidden. New things start DM only, and every change shows in the page's history as "via Assistant".

It can never show players anything by itself. When a change would reveal something, hide something, or edit text players can already read, it asks you first:

![The Assistant asks before revealing a page](images/assistant-confirm.png)

**Confirm** makes that one change; **Decline** drops it. The card expires after 15 minutes, or when you send your next message.

## Plothole finder

For DMs, in your own view. After a session, press **Plothole finder** next to **New chat**, pick the universe and which pages to check, and press **Find plot holes**.

![The Plothole finder after a check](images/assistant-plot-holes.png)

- **Pages changed since the last check** (the default) reads only what changed since the last check that finished. **Every page** reads the whole universe, up to 100 pages, newest changes first.
- The Assistant reads one page at a time, together with the pages it links to, its relationships, the pages that link to it and its parent, as you see them, secrets included. It looks for facts that contradict each other, impossible timelines, characters who know what they couldn't, and loose ends that no longer fit.
- It takes a while: from a few seconds to a few minutes a page, depending on the model and the hardware it runs on, because the model thinks before it answers. Checking every page is best left running after the session. The check runs on the server, so you can leave the page or close the browser. Plot holes show up as they are found, and **Stop** ends the check at once and keeps what it found.
- Each plot hole names the pages to compare, as links. **Dismiss** the ones that aren't real or that you fixed: a later check doesn't report a dismissed one again. **Show dismissed** brings them back.
- Every DM sees the same checks; players never see them. The last 20 checks are kept, and the bin icon deletes one.
- One check runs at a time. Chats wait a little while it runs, because they share the model.

The model only reports what it finds in your notes, but a small model can be wrong both ways: it reports things that are fine and misses real problems. Treat the list as a second reader, not a verdict.

## With Sourcebooks

When [Sourcebooks](Sourcebooks.md) is installed and on, your own Assistant can also use your rulebooks: look up a creature, spell, item or table, and ask the books a rules question. What it finds shows as a card in the chat: the statblock, the answer with its book and page, suggestions, or a roll. **Roll again** and the table buttons on a roll card send your next message for you, and **View entry** opens it in Sourcebooks. Cards are kept with the chat. Players and view-as never get any of this.

Rulebook text is someone else's writing, so after the Assistant has read some, it makes no change to the wiki in that same answer. It tells you what it would change instead; say so in your next message and it does it.

With the cloud model on, rulebook text stays on your server by default, so the Assistant can't use your books then, and the Sourcebooks page keeps its own Ask tab. A DM can tick **Also send rulebook text from Sourcebooks to Anthropic** to change that; check your books' licences first.

While you view as a player, the Assistant answers as that player and changes nothing. Those chats show up only while you view as that player.

## Good to know

- One answer is written at a time by default; others wait in line, and the chat says so. **Stop** ends an answer early.
- A message can be up to 2,000 characters.
- It answers in the language you write in. Small models sometimes slip into another one; ask again, or write in the language you want.
- Models can get tool calls wrong. Read what it says it did, and check the page history.
- The model on your server is Inkling 2 Mini unless a DM picked another one. All three think before they answer, so the first words can take a while to appear. Inkling 2 Mini writes English best; its answers in German are weaker. Without a GPU an answer can take a few minutes; Gemma 4 12B is the quickest.
