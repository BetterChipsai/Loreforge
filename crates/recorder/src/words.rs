//! What the bot says on Discord, in English and German.
//!
//! Discord shows a command's answer in the language of the person who used it, and everything else
//! in the language of the server. These texts are not in the web app's locale files because they
//! never reach it.

use crate::store::Reason;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Language {
    English,
    German,
}

impl Language {
    /// From one of Discord's locales, such as `en-GB` or `de`.
    pub fn of(locale: Option<&str>) -> Self {
        match locale {
            Some(locale) if locale == "de" || locale.starts_with("de-") => Self::German,
            _ => Self::English,
        }
    }

    fn pick<'a>(self, english: &'a str, german: &'a str) -> &'a str {
        match self {
            Self::English => english,
            Self::German => german,
        }
    }

    pub fn announcement(self, channel: u64) -> String {
        match self {
            Self::English => format!(
                "🔴 **Recording <#{channel}>**\n\
                 Everyone in this voice channel is being recorded, each person in their own file. The files \
                 are kept on this group's own Loreforge server.\n\
                 If you don't want to be recorded, mute yourself or leave the channel. Anyone in the channel \
                 can stop the recording."
            ),
            Self::German => format!(
                "🔴 **<#{channel}> wird aufgenommen**\n\
                 Alle in diesem Sprachkanal werden aufgenommen, jede Person in einer eigenen Datei. Die \
                 Dateien bleiben auf dem Loreforge-Server dieser Gruppe.\n\
                 Wenn du nicht aufgenommen werden möchtest, schalte dein Mikrofon stumm oder verlasse den \
                 Kanal. Alle im Kanal können die Aufnahme beenden."
            ),
        }
    }

    pub fn goes_on(self, channel: u64) -> String {
        match self {
            Self::English => format!("🔴 **The recording of <#{channel}> goes on.**"),
            Self::German => format!("🔴 **Die Aufnahme von <#{channel}> geht weiter.**"),
        }
    }

    /// After a restart that took too long, or when it can't go on for another reason.
    pub fn doesnt_go_on(self, channel: u64) -> String {
        match self {
            Self::English => format!(
                "**The recording of <#{channel}> doesn't go on** after Loreforge's restart. What was recorded \
                 before is kept. Type `/record` to begin a new one."
            ),
            Self::German => format!(
                "**Die Aufnahme von <#{channel}> geht nach dem Neustart von Loreforge nicht weiter.** Was \
                 vorher aufgenommen wurde, bleibt erhalten. Mit `/record` beginnst du eine neue."
            ),
        }
    }

    /// The answer to a command when the recording ended before the bot was in the channel.
    pub fn never_began(self) -> &'static str {
        self.pick(
            "The recording was stopped before it began.",
            "Die Aufnahme wurde beendet, bevor sie begonnen hat.",
        )
    }

    pub fn newcomers(self, mentions: &str) -> String {
        match self {
            Self::English => format!("{mentions} This voice channel is being recorded."),
            Self::German => format!("{mentions} Dieser Sprachkanal wird gerade aufgenommen."),
        }
    }

    pub fn stop(self) -> &'static str {
        self.pick("Stop recording", "Aufnahme beenden")
    }

    pub fn stopped_by(self, user: u64) -> String {
        match self {
            Self::English => format!("<@{user}> stopped the recording."),
            Self::German => format!("<@{user}> hat die Aufnahme beendet."),
        }
    }

    pub fn paused(self) -> &'static str {
        self.pick(
            "⏸️ Loreforge is restarting. The recording goes on as soon as it is back.",
            "⏸️ Loreforge startet neu. Die Aufnahme geht weiter, sobald es wieder da ist.",
        )
    }

    /// The end of a recording of `millis`, in which `tracks` people spoke.
    pub fn ended(self, reason: Reason, millis: u64, tracks: usize) -> String {
        let why = match reason {
            Reason::Stopped | Reason::Interrupted => "",
            Reason::Empty => self.pick(
                "Nobody was left in the channel. ",
                "Es war niemand mehr im Kanal. ",
            ),
            Reason::TooLong => self.pick(
                "It reached the longest time a recording can have. ",
                "Sie hat die längste mögliche Dauer erreicht. ",
            ),
            Reason::Disk => self.pick(
                "There is no space left on Loreforge's server. ",
                "Auf dem Loreforge-Server ist kein Platz mehr. ",
            ),
            Reason::Removed => self.pick(
                "The bot was removed from the channel. ",
                "Der Bot wurde aus dem Kanal entfernt. ",
            ),
            Reason::Lost => self.pick(
                "The connection to Discord was lost. ",
                "Die Verbindung zu Discord ist abgebrochen. ",
            ),
        };
        if tracks == 0 {
            let nothing = self.pick(
                "**The recording ended.** Nobody said anything, so nothing was kept.",
                "**Die Aufnahme ist beendet.** Niemand hat etwas gesagt, deshalb wurde nichts gespeichert.",
            );
            return format!("{why}{nothing}");
        }
        let seconds = millis / 1_000;
        let length = format!("{}:{:02}:{:02}", seconds / 3_600, seconds / 60 % 60, seconds % 60);
        let files = match (self, tracks) {
            (Self::English, 1) => "one file".to_owned(),
            (Self::English, tracks) => format!("{tracks} files"),
            (Self::German, 1) => "eine Datei".to_owned(),
            (Self::German, tracks) => format!("{tracks} Dateien"),
        };
        match self {
            Self::English => format!(
                "{why}**The recording ended** after {length} ({files}). The DM finds it in Loreforge under \
                 Recordings."
            ),
            Self::German => format!(
                "{why}**Die Aufnahme ist beendet**, nach {length} ({files}). Die Spielleitung findet sie in \
                 Loreforge unter Aufnahmen."
            ),
        }
    }

    pub fn refusal(self, refusal: Refused) -> &'static str {
        match refusal {
            Refused::NotInVoice => self.pick(
                "Join a voice channel first. The bot records the channel you are in.",
                "Geh zuerst in einen Sprachkanal. Der Bot nimmt den Kanal auf, in dem du bist.",
            ),
            Refused::Running => self.pick(
                "A recording is already running. There can be only one at a time.",
                "Es läuft schon eine Aufnahme. Es geht nur eine zur gleichen Zeit.",
            ),
            Refused::NotRunning => self.pick("Nothing is being recorded.", "Es läuft keine Aufnahme."),
            Refused::Outside => self.pick(
                "Only people in the recorded voice channel can stop the recording.",
                "Nur Leute im aufgenommenen Sprachkanal können die Aufnahme beenden.",
            ),
            Refused::Disk => self.pick(
                "There isn't enough space left on Loreforge's server to record.",
                "Auf dem Loreforge-Server ist nicht genug Platz für eine Aufnahme.",
            ),
            Refused::Busy => self.pick(
                "Loreforge is being updated. Try again in a few minutes.",
                "Loreforge wird gerade aktualisiert. Versuch es in ein paar Minuten noch einmal.",
            ),
            Refused::NoAnswer => self.pick(
                "The bot couldn't join the voice channel. Check that it may view the channel and connect to \
                 it, and that the channel isn't full.",
                "Der Bot konnte den Sprachkanal nicht betreten. Prüfe, ob er den Kanal sehen und sich \
                 verbinden darf und ob der Kanal nicht voll ist.",
            ),
            Refused::NoUdp => self.pick(
                "No sound reaches Loreforge. Its server must be able to send and receive UDP packets.",
                "Bei Loreforge kommt kein Ton an. Der Server muss UDP-Pakete senden und empfangen können.",
            ),
            Refused::Failed => self.pick(
                "The recording couldn't start. Loreforge's log says why.",
                "Die Aufnahme konnte nicht starten. Der Grund steht im Log von Loreforge.",
            ),
        }
    }

    /// Commands and their descriptions are registered once, in both languages.
    pub fn record(self) -> &'static str {
        self.pick(
            "Record the voice channel you are in, one file per person",
            "Den Sprachkanal aufnehmen, in dem du bist, eine Datei pro Person",
        )
    }

    pub fn stop_command(self) -> &'static str {
        self.pick("Stop the recording", "Die Aufnahme beenden")
    }
}

/// Why the bot doesn't do what it was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    NotInVoice,
    Running,
    NotRunning,
    Outside,
    Disk,
    Busy,
    /// Discord didn't let the bot into the channel.
    NoAnswer,
    /// No UDP packets come through.
    NoUdp,
    Failed,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_language_follows_discord() {
        assert_eq!(Language::of(Some("de")), Language::German);
        assert_eq!(Language::of(Some("en-GB")), Language::English);
        assert_eq!(Language::of(Some("fr")), Language::English);
        assert_eq!(Language::of(None), Language::English);
    }

    #[test]
    fn the_end_says_how_long_and_how_many() {
        let text = Language::English.ended(Reason::Empty, 11_525_000, 5);
        assert_eq!(
            text,
            "Nobody was left in the channel. **The recording ended** after 3:12:05 (5 files). The DM finds it \
             in Loreforge under Recordings."
        );
        let text = Language::German.ended(Reason::Stopped, 61_000, 1);
        assert!(text.contains("0:01:01") && text.contains("eine Datei"), "{text}");
        assert!(
            Language::English
                .ended(Reason::Stopped, 61_000, 0)
                .contains("nothing was kept")
        );
    }

    /// Discord refuses longer descriptions.
    #[test]
    fn descriptions_are_short_enough() {
        for language in [Language::English, Language::German] {
            assert!(language.record().chars().count() <= 100);
            assert!(language.stop_command().chars().count() <= 100);
            assert!(language.stop().chars().count() <= 80);
        }
    }
}
