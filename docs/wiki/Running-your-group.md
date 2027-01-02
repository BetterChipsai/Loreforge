# Running your group

This page is for DMs. Everything here is under **Game master** in the sidebar.

## Players & invites

![Players & invites](images/players.png)

**Invite a player:** click **Create invite link**, copy the link (it's shown only once) and send it. It works once, for 7 days. A suggested display name is optional; the player can change it. **Open invites** lists the links not used yet, and **Revoke** cancels one.

The **⋯** menu next to an account can:
- **Rename** the account's display name.
- **Create password reset link**, when someone forgot their password, a player or another DM. It works once, for 24 hours.
- **Make DM** or **Make player**. A new DM sees every secret at once, and making them a player again can't undo what they saw.
- **Deactivate** an account: they are signed out everywhere and can't sign in until you **Reactivate** them. Their pages and audiences stay as they are.

Loreforge is made for a few DMs and up to about 12 players.

## Your recovery key

From the next release (see [Home](Home.md#coming-soon)). If you forget your password, your recovery key lets you set a new one yourself: choose **Forgot your password?** on the sign-in page and enter your username, the key and a new password. The key then stops working, and Loreforge shows you a new one to save.

![Forgot your password? with a recovery key](images/forgot-password.png)

You get the key once, when you set up Loreforge. Keep it in a password manager, or on paper with your campaign notes. Under **Account → Recovery key** you see when yours was made, and you can replace it with a new one after entering your password. DMs added later, and DMs from before recovery keys existed, create theirs there.

![A new recovery key under Account](images/account-recovery-key.png)

A reset link from another DM, or a reset on the server, removes your key, so create a new one afterwards. Players have no recovery key: they ask you for a reset link.

## Tags, universes and the trash

- **Tags** lists every tag and how many pages use it. Tick **Players see this tag** to show one to players.
- **Universes** creates, renames and deletes universes, and sets each one's audience and home page. Only an empty universe can be deleted.
- **Trash** holds deleted pages for 30 days. **Restore** brings one back; **Delete for good** removes it and its history.

## Backup & export

**Download backup** gives you one file with the whole campaign: every page, image, map and account. Make one before big changes and keep it somewhere other than the server. It holds every secret and the password hashes, so treat it like the server itself. [Discord recordings](Discord-recording.md) aren't in it, because they are large: download those on their own. Restoring one is a server task (see [Self-hosting](Self-hosting.md#backups)).

**Download export** gives you the campaign as one JSON file, to read or move to another tool. It leaves out passwords and images.

## Updates

**Updates** shows the version you run. **Check for updates** asks GitHub for a newer release, and **Install update** installs it:

1. Loreforge downloads the release and checks its signature.
2. It tests the new version on a copy of your database.
3. It makes a backup, then restarts. The wiki is offline for about a minute.

If the new version doesn't start, the old one comes back by itself, with your data as it was. Some releases need a new server image instead; the page says so, and whoever hosts Loreforge updates it (see [Self-hosting](Self-hosting.md#updates)).

## Settings and modules

**Settings** shows how the server is set up, such as its address and whether HTTPS is on. It changes nothing; the host sets these.

**Modules** switches the optional parts on and off: [AI agent access](AI-agents.md), the [Assistant](Assistant.md#set-up-the-assistant) (where its model runs, and the optional cloud model), [DM suggestions](DM-suggestions.md), the [Discord recorder](Discord-recording.md), [Speech to text](Transcripts.md) and [Sourcebooks](Sourcebooks.md).
