# Assistant

The Assistant is a chat that answers questions about your wiki: who someone is, what happened last session, how places connect. Players and DMs both can use it. It appears as **Assistant** in the sidebar once the host has connected a model (see [Self-hosting](Self-hosting.md#optional-parts)).

![A player asks the Assistant about an NPC](images/assistant-player.png)

## What it knows

The Assistant looks things up in the wiki as the person asking. A player's Assistant knows only what that player can see, and a hidden page doesn't exist for it. It looks things up again for every answer, so hiding a page takes effect at once. The lines above the answer show what it looked up.

It sticks to your campaign and its game, rules and dice included. It turns down homework, code and general questions, and it won't solve your riddles for players.

## Your chats are private

A chat belongs to the person who started it. Nobody else can open it, DMs included. **New chat** starts a fresh one, and the bin icon deletes one. Chats are kept in server backups.

The model runs on a server your group controls; Loreforge sends your text nowhere else.

## What it can do for a DM

In your own view (not while viewing as a player) the Assistant can also change the wiki for you: create and edit pages, sheet fields, tags and relationships, put pins and areas on maps, move pages to the trash, restore an earlier revision, and list what is still hidden. New things start DM only, and every change shows in the page's history as "via Assistant".

It can never show players anything by itself. When a change would reveal something, hide something, or edit text players can already read, it asks you first:

![The Assistant asks before revealing a page](images/assistant-confirm.png)

**Confirm** makes that one change; **Decline** drops it. The card expires after 15 minutes, or when you send your next message.

## With Sourcebooks

When [Sourcebooks](Sourcebooks.md) is installed and on, your own Assistant can also use your rulebooks: look up a creature, spell, item or table, and ask the books a rules question. What it finds shows as a card in the chat: the statblock, the answer with its book and page, suggestions, or a roll. **Roll again** and the table buttons on a roll card send your next message for you, and **View entry** opens it in Sourcebooks. Cards are kept with the chat. Players and view-as never get any of this.

Rulebook text is someone else's writing, so after the Assistant has read some, it makes no change to the wiki in that same answer. It tells you what it would change instead; say so in your next message and it does it.

While you view as a player, the Assistant answers as that player and changes nothing. Those chats show up only while you view as that player.

## Good to know

- One answer is written at a time by default; others wait in line, and the chat says so. **Stop** ends an answer early.
- A message can be up to 2,000 characters.
- Small models can get tool calls wrong. Read what it says it did, and check the page history.
