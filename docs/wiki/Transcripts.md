# Transcripts

Loreforge can turn the recordings of a session into text: who said what, and when. It happens on your own server, so no recording is sent anywhere else. Only DMs see transcripts.

![A transcript: the recordings of a session, and below them what each player said](images/transcript.png)

It's an optional module called **Speech to text**. It is off until a DM installs it.

## What you need to record

**One file for each player.** The module can't tell voices apart, so each file says who is speaking. All files of a session must begin at the same moment, or the lines end up in the wrong order.

**On Discord,** the [Discord recorder](Discord-recording.md) makes such files: choose **Download all** under **Recordings** and unpack the ZIP. With another program, have it record every player in a file of their own.

MP3, WAV, FLAC, AAC, Ogg, M4A and WebM work, in German or English. A transcript can have up to 16 files of up to 4 GB each.

Ask your group before you record them. In many countries you need everyone's consent.

## Install it

Open **Game master → Modules**, find **Speech to text** and click **Install**. Loreforge checks the server first and shows what it will download. Your server needs:

- About 11 GB of free disk space, and room for the recordings.
- An NVIDIA GPU with about 5 GB of free memory, if you have one. It works without, but then needs up to 10 GB of RAM, and a long session can take hours.

When it's done, **Transcripts** appears in the sidebar.

## Make a transcript

1. Open the session log and click **Add recordings**. For a session without a page, open **Transcripts** and click **New transcript**.
2. Pick the language you spoke and click **Create transcript**.
3. Click **Choose files** and pick all files of the session. Loreforge guesses each name from the file name; correct it where it's wrong.

   ![Three files, each with the name of who speaks in it](images/transcript-add.png)

4. Click **Add recordings** and stay on the page until the files are uploaded. After that you can leave. The text of each file appears as soon as it's done.

If a file fails, the page says why. **Transcribe again** tries it once more.

## Read and correct it

- **Listen:** click the time beside a line to hear that moment in that player's recording.
- **Correct:** click the pencil beside a line. The module doesn't know the names in your world, so those are the most likely mistakes.
- **Find:** search for a word, or show only what one person said.
- **Keep a copy:** **Save as text file** downloads the whole transcript.

The session log now has a **Transcript** button that leads here. Players who can see that page don't see the button.

## How long it's kept

Each recording is deleted a week after it was transcribed. To keep them, click **Edit** and tick **Keep the recordings**. The text stays until you delete the transcript.

Transcripts are part of Loreforge's backup, recordings aren't. The [Assistant](Assistant.md) and [AI agents](AI-agents.md) can't read either.

## Remove it

**Uninstall** on the module's card removes the module. Your transcripts stay, and you can still read them. The recordings stay on the server too, unless you tick **Also delete the recordings**.
