# Recording on Discord

If your group plays over Discord, a bot can record the evening for you. It makes one file per person, so nobody's voice covers another's. The bot is your own: it runs inside Loreforge, and the files go straight to your server. Only DMs can hear them.

It comes with the next release (see [Home](Home.md#coming-soon)).

**Ask everyone first.** In many countries, Germany and Austria among them, it is against the law to record people who don't know or don't agree. The bot says in the channel that it is recording, but that doesn't replace asking.

## Set it up

You do this once, and it takes a few minutes. You need a Discord account and the Discord server you play on. Loreforge has to be on https, because a token isn't saved over plain http.

1. Open [Discord's developer page](https://discord.com/developers/applications), choose **New Application** and give it a name. Your players see the bot under that name.
2. Open its **Bot** page, choose **Reset Token** and copy the token. Whoever has it controls the bot, so don't share it.
3. In Loreforge, open **Game master → Modules** and go to **Discord recorder**. Paste the token and choose **Save and switch on**.
4. Choose **Invite to Discord**. Discord asks which server to add the bot to. You need the "Manage Server" permission there.

![The Discord recorder once the bot is signed in](images/recorder.png)

If someone else runs your Discord server, choose **Copy link** and send them the link. It works for an hour after you choose the button. If the bot is added to a server at any other time, it leaves again by itself, so strangers can't record onto your disk.

Your players don't need to set up anything.

## Record an evening

1. Join a voice channel and type `/record` in any text channel. The bot joins, its name starts with **[REC]**, and it announces the recording. It also tells people who join later.
2. Play. The bot listens and never speaks.
3. Type `/stop`, or choose **Stop recording** under the bot's message or on the **Recordings** page.

Anyone in the channel can start and stop a recording. Someone who doesn't want to be recorded can mute themselves or leave the channel: the bot only gets what Discord sends to everyone there.

The recording also ends by itself when everyone has left for two minutes, after 12 hours, or when the disk is almost full. If Loreforge restarts during the game, the recording goes on if it is back within ten minutes and somebody is still in the channel. Otherwise, type `/record` again.

## Listen and download

Open **Recordings** in the sidebar. **Listen** shows one player per person, and **Download all** gives you every file in one ZIP.

![A recording with one file per person](images/recordings.png)

Every file is as long as the whole recording, with silence where the person said nothing. So they line up when you open them together in an audio editor such as Audacity. The format is Ogg Opus, in the quality Discord sent.

To read the evening as text, add the unpacked files to a [transcript](Transcripts.md).

## Good to know

- **Recordings aren't in backups.** Download the ones you want to keep. An evening takes a few hundred megabytes, and the page shows how much space is free.
- **One recording at a time.** The bot can be on several servers, but it records one channel at once.
- **One microphone, one file.** People who share a microphone end up in the same file.
- **The bot must be able to join.** In a private voice channel, give it the "View Channel" and "Connect" permissions there.
- **No sound?** The server must be able to send UDP packets to the internet and get the answers. The card says so when that is the problem (see [Self-hosting](Self-hosting.md#optional-parts)).
- **Switching it off** ends a running recording and keeps it. Your recordings stay until you delete them.
- **Is the token known to someone else?** Choose **Reset Token** on Discord's page again, and save the new one in Loreforge with **Replace token**.
