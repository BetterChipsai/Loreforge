# DM suggestions

DM suggestions helps you run checks at the table. Highlight a passage on a page, then say which player wants to learn it and how. You get a skill to roll and DCs for how much the player learns. After the roll, it drafts what the player learns. You edit the draft and reveal it to that player with one click. Only DMs see any of this.

It comes with the next release (see [Home](Home.md#coming-soon)).

## Turn it on

Open **Game master → Modules** and switch on **DM suggestions**. It uses the model picked for the [Assistant](Assistant.md), so one has to be set up first (see [Self-hosting](Self-hosting.md#optional-parts)). Until then the switch stays off, and the card says why. It needs only that model: it keeps working when you switch the Assistant's chat off.

## Suggest a skill and DC

1. Open a page in your own view, not while viewing as a player. Highlight the passage the player wants to learn about. A small menu appears above it.
2. Click **Suggest skill and DC**.
3. Choose the player. Say how they try to find out, for example "she studies the carvings by torchlight".
4. Click **Suggest**. You get up to three checks. Each check lists DCs and what the player learns at that DC or higher.

The **DM suggestions** button next to **Edit** opens the same dialog. It uses the text you highlighted last, or you type or paste the passage yourself.

![Suggested checks for Mira at the cellar door](images/suggestions-checks.png)

## Reveal what they learn after the roll

1. Click **Enter the roll** on a check and type the player's total. You can also pick **Suggest knowledge after roll** from the menu and choose the skill yourself.
2. Click **Suggest**. You get a draft of what the player learns, and a short note for you on why that total earns this much. If you came from **Enter the roll**, the draft follows the DCs that check listed: the player gets what the highest DC they reached promises, and nothing more.
3. Edit the draft as you like. A blank line starts a new paragraph. The label is for you, and players never see it.
4. Click **Reveal to** and the player's name. The text goes onto the page as a secret block that only that player can see, right after the passage you highlighted. If that passage has changed in the meantime, it goes at the end of the page.

![What Mira learns from an Investigation check of 16, ready to reveal](images/suggestions-reveal.png)

The new block is an ordinary [secret block](Secrets-and-reveals.md#secret-blocks). It shows in the page's history and in the **Still hidden** list. You can edit it later, or show it to more players with **Reveal to…**.

The player has to be able to see the page. If they can't, you still get suggestions, but the reveal button stays off until you share the page with them.

## What the model reads

The model reads three things: the passage you highlighted, what you wrote about the attempt, and what that player can see. What the player can see means their view of this page and of their own characters: quick facts such as languages and level, skills and possessions, history, personality and appearance. After **Enter the roll**, it also reads the DCs that check listed. It reads nothing else you wrote for DMs only, and no other player's secrets. Your text goes to the same model as the Assistant's. If you switched on the cloud model, it goes to Anthropic, and the card shows a cloud badge.

## Good to know

- Treat suggestions as a starting point. A model can misjudge a DC or invent a detail, so read the draft before you reveal it.
- A suggestion waits for the model like an Assistant answer does. If the model stays busy for a minute, try again. The model thinks before it answers, so a suggestion can take a minute or more, and up to five minutes without a GPU.
- Suggestions count toward the same limit as Assistant messages, about 20 a minute per person.
- With the cloud model on, suggestions also count toward its daily limit, the same one the Assistant's chats use (set on the Assistant card).
- A highlighted passage and a revealed text can each be up to 4,000 characters.
