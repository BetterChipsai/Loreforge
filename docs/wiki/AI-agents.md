# AI agents

You can connect an AI agent, such as Claude on claude.ai, Claude Code or a local model in an MCP client, to your wiki. It reads the wiki as you and sees exactly what you see. A DM can also let it write.

## Turn it on

A DM opens **Game master → Modules** and switches on **Allow AI agents**. It's off until then. Switching it off stops every connected agent at once, without deleting anything.

![Modules](images/modules.png)

The same page also holds the cards for the [Assistant](Assistant.md#set-up-the-assistant) and, where it's installed, [Sourcebooks](Sourcebooks.md).

## Connect claude.ai or the Claude apps

This needs Loreforge on HTTPS at an address the internet can reach.

1. In Claude, open **Settings → Connectors → Add custom connector** and enter your wiki's address with `/mcp` at the end, for example `https://wiki.example.com/mcp`.
2. Claude opens Loreforge. Sign in if you need to.
3. Check the app's name and the address it returns to, tick what it may do, and click **Allow**. Approve only a connection you just started yourself.

## Connect with a token

For Claude Code and other MCP clients, open **Account settings → AI agents**.

![Creating a token](images/account-agents.png)

1. Name the token after where you'll use it, such as "Laptop, Claude Code".
2. Pick how long it lasts, and the tools: **Fewer tools for small local models** gives a short list that small models handle better.
3. DMs choose what it may do (below). Click **Create token** and copy it now: it's shown only once.

For Claude Code, the page shows the command to run. Other clients need the **Server address** and a header `Authorization: Bearer <token>`.

## What an agent may do

- **Read what you can see.** Every token and connection can. A player's agent can only read.
- **Create and edit** (DMs only): pages, fields, tags, relationships, and pins and areas on maps. New content starts DM only. Without the next option it can't change anything players can already read.
- **Also show content to players** (DMs only): it can reveal and hide things too. Give this only to an agent you trust, and leave your client's confirmation prompts on: an agent set to approve its own tool calls will reveal things without asking you.

**Sourcebooks.** While [Sourcebooks](Sourcebooks.md) is installed and on, a DM's agent can also read the rulebooks: look up an entry, fetch one by its id, and ask the books a question. Players' agents never get these. An agent that connected before you switched Sourcebooks on sees them once it lists its tools again; reconnecting does that. Rulebook text isn't yours, and an agent can be steered by what it reads, so an agent that may also create and edit is safest with your client's confirmation prompts on.

Every change an agent makes appears in the page's **Revisions** as "via" its name, so you can restore the version before it. It can move pages to the trash, but it can't delete a page, pin or area for good, manage accounts, change settings or upload images. A relationship it deletes doesn't come back, though.

## Stop an agent

**Revoke** next to a token or connected app in **Account settings → AI agents** stops it at once. DMs can revoke anyone's under **Game master → Modules**. Tokens also stop when they expire, or when their owner's password changes.

## Your campaign and the model

What an agent reads goes to the model behind it. With a cloud model, your campaign text, including the secrets you can see, goes to that provider. Use a local model if that matters to you.
