// SPDX-License-Identifier: AGPL-3.0-or-later
//! The connector's commands: one logic, written as slash commands or as words depending on the sheet
//! of capabilities. Words in English and French; the answer speaks the language of the word used.

use serde::Serialize;

/// The language of an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Lang {
    En,
    Fr,
}

impl Lang {
    /// A language named by a person's settings (`fr`, `fr-FR`, `en`…): `None` for anything else
    /// (`auto`, empty).
    pub fn named(s: &str) -> Option<Self> {
        let s = s.trim().to_ascii_lowercase();
        let base = s.split(['-', '_']).next().unwrap_or_default();
        match base {
            "fr" => Some(Self::Fr),
            "en" => Some(Self::En),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Fr => "fr",
        }
    }

    pub fn parse(s: &str) -> Self {
        if s.trim().eq_ignore_ascii_case("fr") {
            Self::Fr
        } else {
            Self::En
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Command {
    /// Link one's own account (in private: a one-time link to the linking page).
    Link,
    /// Unlink one's own account.
    Unlink,
    /// Connect this place to a node (any linked member may ask: the right to manage the node decides).
    Connect,
    /// Disconnect this place.
    Disconnect,
    /// Choose the organisation of one's private conversation.
    Org,
    Help,
}

impl Command {
    /// The slash command's name.
    pub fn slash(&self) -> &'static str {
        match self {
            Self::Link => "link",
            Self::Unlink => "unlink",
            Self::Connect => "connect",
            Self::Disconnect => "disconnect",
            Self::Org => "org",
            Self::Help => "help",
        }
    }

    pub const ALL: [Command; 6] = [
        Command::Link,
        Command::Unlink,
        Command::Connect,
        Command::Disconnect,
        Command::Org,
        Command::Help,
    ];

    pub fn summary(&self, lang: Lang) -> &'static str {
        match (self, lang) {
            (Self::Link, Lang::En) => "Link your account to your Matrix account",
            (Self::Link, Lang::Fr) => "Lier votre compte à votre compte Matrix",
            (Self::Unlink, Lang::En) => "Unlink your account",
            (Self::Unlink, Lang::Fr) => "Délier votre compte",
            (Self::Connect, Lang::En) => "Connect this place to a space",
            (Self::Connect, Lang::Fr) => "Relier ce salon à un espace",
            (Self::Disconnect, Lang::En) => "Disconnect this place from its space",
            (Self::Disconnect, Lang::Fr) => "Délier ce salon de son espace",
            (Self::Org, Lang::En) => "Choose the organisation of our private conversation",
            (Self::Org, Lang::Fr) => "Choisir l'organisation de notre conversation privée",
            (Self::Help, Lang::En) => "What I can do",
            (Self::Help, Lang::Fr) => "Ce que je sais faire",
        }
    }
}

/// The words of each command (lower case), English then French.
const WORDS: [(&str, Command, Lang); 14] = [
    ("link", Command::Link, Lang::En),
    ("lier", Command::Link, Lang::Fr),
    ("unlink", Command::Unlink, Lang::En),
    ("délier", Command::Unlink, Lang::Fr),
    ("delier", Command::Unlink, Lang::Fr),
    ("connect", Command::Connect, Lang::En),
    ("relier", Command::Connect, Lang::Fr),
    ("disconnect", Command::Disconnect, Lang::En),
    ("org", Command::Org, Lang::En),
    ("organisation", Command::Org, Lang::Fr),
    ("organization", Command::Org, Lang::En),
    ("help", Command::Help, Lang::En),
    ("aide", Command::Help, Lang::Fr),
    ("?", Command::Help, Lang::En),
];

/// A command read in a message: the command, its language, the rest of the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parsed {
    pub command: Command,
    pub lang: Lang,
    pub args: String,
}

/// Reads a command in a text. In a place, only with the prefix (`!connect`); in a private
/// conversation the prefix is optional. "délier le salon" / "unlink place" disconnect the place.
pub fn parse(text: &str, prefix: &str, private: bool) -> Option<Parsed> {
    let t = text.trim();
    let rest = match t.strip_prefix(prefix) {
        Some(r) if !prefix.is_empty() => r,
        _ if private => t.strip_prefix('/').unwrap_or(t),
        _ => return None,
    };
    let lower = rest.trim().to_lowercase();
    let (word, args) = match lower.split_once(char::is_whitespace) {
        Some((w, a)) => (w.to_owned(), a.trim().to_owned()),
        None => (lower.clone(), String::new()),
    };
    let (command, lang) = WORDS
        .iter()
        .find(|(w, _, _)| *w == word)
        .map(|(_, c, l)| (*c, *l))?;
    // "délier le salon", "unlink place", "unlink channel": the place, not the person.
    let place_words = [
        "le salon",
        "salon",
        "le groupe",
        "groupe",
        "place",
        "channel",
        "group",
        "the place",
    ];
    if command == Command::Unlink && place_words.contains(&args.as_str()) {
        return Some(Parsed {
            command: Command::Disconnect,
            lang,
            args: String::new(),
        });
    }
    Some(Parsed {
        command,
        lang,
        args,
    })
}

/// What the connector says (English and French).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Say {
    Hello,
    LinkFirst,
    LinkHere,
    ChooseHere,
    Linked,
    AlreadyLinked,
    Unlinked,
    NotLinked,
    ConnectSent,
    NotConnected,
    Connected,
    Disconnected,
    AgentNeedsLink,
    OrgChoose,
    OrgSet,
    OrgUnknown,
    NoSpace,
    Help,
    Archived,
    Failed,
    /// A command to link one's account written in a place of several people
    /// (`[channels] link_private_only`): nothing is sent, the person is asked to write in private.
    PrivateOnly,
    /// After the linking, in private: the agent of the person's own space answers there.
    Welcome,
    /// After the linking, in private: the agent is not in the person's own space.
    WelcomeNoAgent,
    /// A person linked before her own space of the channel existed: it was made for her (and its agent
    /// is there), the conversation now goes there and comes back.
    SpaceReady,
    /// The same, its agent not there (yet).
    SpaceReadyNoAgent,
    /// What the person wrote in her own space of the channel from an application, back in her private
    /// conversation (`{body}`: her text).
    FromApp,
    /// A call held for her, put to her in private (oz-confirmations): `{who}` asks, `{what}` (the action),
    /// `{where}` (" in “space”" or nothing), `{details}` (a line of its input or nothing).
    AskServer,
    /// The message after it: how to answer.
    AskReply,
    /// A call that needs her device: told, with where to decide (`{page}`).
    AskDevice,
    /// The choices of a message with buttons: `{options}` (« A », « B » ou « C »).
    AskChoose,
    /// Approved from here and done.
    AskDone,
    /// Approved from here; it runs (or waits for something else).
    AskApproved,
    /// Approved from here, and it failed (`{error}`).
    AskFailed,
    /// Rejected from here.
    AskRejected,
    /// An answer to a call that needs her device: refused, where to decide (`{page}`).
    AskDeviceOnly,
    /// An answer the core did not take (`{reason}`).
    AskRefused,
    /// A choice taken (`{choice}`).
    AskChosen,
    /// The trace in her own space of the channel: a question put to her there (`{channel}`).
    AskTrace,
    /// The trace of her answer (`{answer}`).
    AskTraceAnswer,
}

impl Say {
    /// The name of a sentence in `[channels.texts]` (`<name>.<language>` replaces it).
    pub fn key(&self) -> &'static str {
        use Say::*;
        match self {
            Hello => "hello",
            LinkFirst => "link_first",
            LinkHere => "link_here",
            ChooseHere => "choose_here",
            Linked => "linked",
            AlreadyLinked => "already_linked",
            Unlinked => "unlinked",
            NotLinked => "not_linked",
            ConnectSent => "connect_sent",
            NotConnected => "not_connected",
            Connected => "connected",
            Disconnected => "disconnected",
            AgentNeedsLink => "agent_needs_link",
            OrgChoose => "org_choose",
            OrgSet => "org_set",
            OrgUnknown => "org_unknown",
            NoSpace => "no_space",
            Help => "help",
            Archived => "archived",
            Failed => "failed",
            PrivateOnly => "private_only",
            Welcome => "welcome",
            WelcomeNoAgent => "welcome_no_agent",
            SpaceReady => "space_ready",
            SpaceReadyNoAgent => "space_ready_no_agent",
            FromApp => "from_app",
            AskServer => "ask_server",
            AskReply => "ask_reply",
            AskDevice => "ask_device",
            AskChoose => "ask_choose",
            AskDone => "ask_done",
            AskApproved => "ask_approved",
            AskFailed => "ask_failed",
            AskRejected => "ask_rejected",
            AskDeviceOnly => "ask_device_only",
            AskRefused => "ask_refused",
            AskChosen => "ask_chosen",
            AskTrace => "ask_trace",
            AskTraceAnswer => "ask_trace_answer",
        }
    }

    pub const ALL: [Say; 39] = [
        Say::Hello,
        Say::LinkFirst,
        Say::LinkHere,
        Say::ChooseHere,
        Say::Linked,
        Say::AlreadyLinked,
        Say::Unlinked,
        Say::NotLinked,
        Say::ConnectSent,
        Say::NotConnected,
        Say::Connected,
        Say::Disconnected,
        Say::AgentNeedsLink,
        Say::OrgChoose,
        Say::OrgSet,
        Say::OrgUnknown,
        Say::NoSpace,
        Say::Help,
        Say::Archived,
        Say::Failed,
        Say::PrivateOnly,
        Say::Welcome,
        Say::WelcomeNoAgent,
        Say::SpaceReady,
        Say::SpaceReadyNoAgent,
        Say::FromApp,
        Say::AskServer,
        Say::AskReply,
        Say::AskDevice,
        Say::AskChoose,
        Say::AskDone,
        Say::AskApproved,
        Say::AskFailed,
        Say::AskRejected,
        Say::AskDeviceOnly,
        Say::AskRefused,
        Say::AskChosen,
        Say::AskTrace,
        Say::AskTraceAnswer,
    ];
}

/// The sentence, with `{…}` filled by the caller (`fill`).
pub fn say(what: Say, lang: Lang) -> &'static str {
    use Say::*;
    match (what, lang) {
        (Hello, Lang::En) => {
            "Hello, I am {name}, the connector of {stroma}. I copy nothing until a linked member writes {connect} (a member links her account in a private message to me: {link})."
        }
        (Hello, Lang::Fr) => {
            "Bonjour, je suis {name}, le connecteur de {stroma}. Je ne copie rien tant qu'un membre lié n'écrit pas {connect} (un membre lie son compte en m'écrivant en privé : {link})."
        }
        (LinkFirst, Lang::En) => {
            "Link your account first: write {link} to me in a private message."
        }
        (LinkFirst, Lang::Fr) => "Liez d'abord votre compte : écrivez-moi {link} en privé.",
        (LinkHere, Lang::En) => {
            "Open this link within 10 minutes to link your account (once only): {url}"
        }
        (LinkHere, Lang::Fr) => {
            "Ouvrez ce lien dans les 10 minutes pour lier votre compte (une seule fois) : {url}"
        }
        (ChooseHere, Lang::En) => {
            "Open this link within 10 minutes to choose the space this place connects to (once only): {url}"
        }
        (ChooseHere, Lang::Fr) => {
            "Ouvrez ce lien dans les 10 minutes pour choisir l'espace auquel relier ce salon (une seule fois) : {url}"
        }
        (Linked, Lang::En) => {
            "Your account is linked to {user}. Your messages in connected places are now written in your name."
        }
        (Linked, Lang::Fr) => {
            "Votre compte est lié à {user}. Vos messages dans les salons reliés sont désormais écrits en votre nom."
        }
        (AlreadyLinked, Lang::En) => {
            "Your account is already linked to {user} ({unlink} to unlink it)."
        }
        (AlreadyLinked, Lang::Fr) => {
            "Votre compte est déjà lié à {user} ({unlink} pour le délier)."
        }
        (Unlinked, Lang::En) => "Your account is unlinked; its session is closed.",
        (Unlinked, Lang::Fr) => "Votre compte est délié ; sa session est fermée.",
        (NotLinked, Lang::En) => "Your account is not linked.",
        (NotLinked, Lang::Fr) => "Votre compte n'est pas lié.",
        (ConnectSent, Lang::En) => "I sent you a private message to choose the space.",
        (ConnectSent, Lang::Fr) => "Je vous ai écrit en privé pour choisir l'espace.",
        (NotConnected, Lang::En) => "This place is not connected to a space.",
        (NotConnected, Lang::Fr) => "Ce salon n'est relié à aucun espace.",
        (Connected, Lang::En) => {
            "This place is now connected to the space {node} by {user}: what is written here is written there, and back. People who are not linked take part as guests."
        }
        (Connected, Lang::Fr) => {
            "Ce salon est désormais relié à l'espace {node} par {user} : ce qui s'écrit ici s'écrit là-bas, et inversement. Les personnes non liées y participent comme invitées."
        }
        (Disconnected, Lang::En) => {
            "This place is no longer connected to the space {node}: nothing is copied any more."
        }
        (Disconnected, Lang::Fr) => {
            "Ce salon n'est plus relié à l'espace {node} : plus rien n'est copié."
        }
        (AgentNeedsLink, Lang::En) => {
            "To call the agent, link your account: write {link} to me in a private message."
        }
        (AgentNeedsLink, Lang::Fr) => {
            "Pour appeler l'agent, liez votre compte : écrivez-moi {link} en privé."
        }
        (OrgChoose, Lang::En) => "Several organisations: write {org} followed by one of: {list}",
        (OrgChoose, Lang::Fr) => {
            "Plusieurs organisations : écrivez {org} suivi de l'une de : {list}"
        }
        (OrgSet, Lang::En) => "Our private conversation now goes to your space in {node}.",
        (OrgSet, Lang::Fr) => "Notre conversation privée va désormais dans votre espace de {node}.",
        (OrgUnknown, Lang::En) => "No such organisation among yours: {list}",
        (OrgUnknown, Lang::Fr) => "Aucune organisation de ce nom parmi les vôtres : {list}",
        (NoSpace, Lang::En) => "You have no personal space where I can bring our conversation.",
        (NoSpace, Lang::Fr) => "Vous n'avez pas d'espace personnel où porter notre conversation.",
        (Help, Lang::En) => {
            "In a private message: {link}, {unlink}, {org}. In a place: {connect}, {disconnect}. Call the agent with @{agent}."
        }
        (Help, Lang::Fr) => {
            "En privé : {link}, {unlink}, {org}. Dans un salon : {connect}, {disconnect}. Appelez l'agent avec @{agent}."
        }
        (Archived, Lang::En) => "The space {node} is archived: this place is no longer connected.",
        (Archived, Lang::Fr) => "L'espace {node} est archivé : ce salon n'est plus relié.",
        (Failed, Lang::En) => "That did not work: {why}",
        (Failed, Lang::Fr) => "Cela n'a pas marché : {why}",
        (PrivateOnly, Lang::En) => {
            "Mmmh, shall we do this in private instead? Send me {link} in a private conversation so I can connect your {identity} to your {app} account."
        }
        (PrivateOnly, Lang::Fr) => {
            "Mmmh, ça te dit qu'on fasse ça en privé plutôt ? Envoie-moi {link} dans une conversation privée pour que je connecte ton {identity} à ton compte {app}."
        }
        (Welcome, Lang::En) => {
            "Done, your {identity} is linked to your {app} account. Here you talk directly with {agent_label}: ask it questions or ask it to act on your account. To connect a {name} {place} to a space, add me to the {place} and write {connect}."
        }
        (Welcome, Lang::Fr) => {
            "C'est fait, ton {identity} est relié à ton compte {app}. Ici, tu parles directement avec {agent_label} : pose-lui des questions ou demande-lui d'agir sur ton compte. Pour relier un {place} {name} à un espace, ajoute-moi au {place} et écris {connect}."
        }
        (WelcomeNoAgent, Lang::En) => {
            "Done, your {identity} is linked to your {app} account. Your messages here go to your space “{space}”. To talk with {agent_label} here, let it into that space. To connect a {name} {place} to a space, add me to the {place} and write {connect}."
        }
        (WelcomeNoAgent, Lang::Fr) => {
            "C'est fait, ton {identity} est relié à ton compte {app}. Tes messages ici arrivent dans ton espace « {space} ». Pour parler ici avec {agent_label}, fais-lui une place dans cet espace. Pour relier un {place} {name} à un espace, ajoute-moi au {place} et écris {connect}."
        }
        (SpaceReady, Lang::En) => {
            "New: your space “{space}” is ready in your {app} account. This conversation is kept in step with it: your messages here go there, {agent_label} answers you here, and what you write there from {app} comes back here."
        }
        (SpaceReady, Lang::Fr) => {
            "Nouveau : ton espace « {space} » est prêt dans ton compte {app}. Cette conversation y est synchronisée : tes messages ici y arrivent, {agent_label} te répond ici, et ce que tu y écris depuis {app} revient ici."
        }
        (SpaceReadyNoAgent, Lang::En) => {
            "New: your space “{space}” is ready in your {app} account. This conversation is kept in step with it: your messages here go there, and what you write there from {app} comes back here. To talk with {agent_label} here, let it into that space."
        }
        (SpaceReadyNoAgent, Lang::Fr) => {
            "Nouveau : ton espace « {space} » est prêt dans ton compte {app}. Cette conversation y est synchronisée : tes messages ici y arrivent, et ce que tu y écris depuis {app} revient ici. Pour parler ici avec {agent_label}, fais-lui une place dans cet espace."
        }
        (FromApp, Lang::En) => "You (app): {body}",
        (FromApp, Lang::Fr) => "Vous (appli) : {body}",
        (AskServer, Lang::En) => "🔔 {who} asks for your agreement: {what}{where}.{details}",
        (AskServer, Lang::Fr) => "🔔 {who} attend ton accord : {what}{where}.{details}",
        (AskReply, Lang::En) => "Reply « yes » or « no » (or 👍 / 👎).",
        (AskReply, Lang::Fr) => "Réponds « oui » ou « non » (ou 👍 / 👎).",
        (AskDevice, Lang::En) => {
            "🔔 {who} asks for your agreement: {what}{where}.{details}\nThis one is decided in {app}, from your device: {page}"
        }
        (AskDevice, Lang::Fr) => {
            "🔔 {who} attend ton accord : {what}{where}.{details}\nCelle-ci se valide dans {app}, depuis ton appareil : {page}"
        }
        (AskChoose, Lang::En) => "Reply {options}.",
        (AskChoose, Lang::Fr) => "Réponds {options}.",
        (AskDone, Lang::En) => "👍 Done: {what}.",
        (AskDone, Lang::Fr) => "👍 C'est fait : {what}.",
        (AskApproved, Lang::En) => "👍 Agreed: {what}.",
        (AskApproved, Lang::Fr) => "👍 C'est accepté : {what}.",
        (AskFailed, Lang::En) => "Agreed, but it did not work: {error}",
        (AskFailed, Lang::Fr) => "Accepté, mais ça n'a pas marché : {error}",
        (AskRejected, Lang::En) => "👎 Refused: nothing is done.",
        (AskRejected, Lang::Fr) => "👎 Refusé : rien n'est fait.",
        (AskDeviceOnly, Lang::En) => {
            "Your answer here is not enough for this one: decide it in {app}, from your device: {page}"
        }
        (AskDeviceOnly, Lang::Fr) => {
            "Ta réponse ici ne suffit pas pour celle-ci : elle se valide dans {app}, depuis ton appareil : {page}"
        }
        (AskRefused, Lang::En) => "Your answer was not taken: {reason}",
        (AskRefused, Lang::Fr) => "Ta réponse n'a pas été prise : {reason}",
        (AskChosen, Lang::En) => "Noted: {choice}.",
        (AskChosen, Lang::Fr) => "C'est noté : {choice}.",
        (AskTrace, Lang::En) => "🔔 Asked on {channel}: {what}{where}.",
        (AskTrace, Lang::Fr) => "🔔 Demandé sur {channel} : {what}{where}.",
        (AskTraceAnswer, Lang::En) => "{answer} on {channel}: {what}.",
        (AskTraceAnswer, Lang::Fr) => "{answer} sur {channel} : {what}.",
    }
}

/// Fills the `{name}` holes of a sentence.
pub fn fill(text: &str, values: &[(&str, &str)]) -> String {
    let mut out = text.to_owned();
    for (k, v) in values {
        out = out.replace(&format!("{{{k}}}"), v);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_read_in_both_languages() {
        let p = parse("!relier", "!", false).unwrap();
        assert_eq!((p.command, p.lang), (Command::Connect, Lang::Fr));
        assert_eq!(parse("!connect", "!", false).unwrap().lang, Lang::En);
        // In a place, a word without the prefix is a message.
        assert!(parse("relier", "!", false).is_none());
        assert!(parse("hello !connect", "!", false).is_none());
        // In private, the prefix is optional; a slash works too.
        assert_eq!(parse("lier", "!", true).unwrap().command, Command::Link);
        assert_eq!(parse("/link", "!", true).unwrap().command, Command::Link);
        assert_eq!(parse("Délier", "!", true).unwrap().command, Command::Unlink);
        assert_eq!(
            parse("!délier le salon", "!", false).unwrap().command,
            Command::Disconnect
        );
        assert_eq!(
            parse("!unlink place", "!", false).unwrap().command,
            Command::Disconnect
        );
        let o = parse("!org Acme Studio", "!", true).unwrap();
        assert_eq!((o.command, o.args.as_str()), (Command::Org, "acme studio"));
        assert!(parse("!dance", "!", false).is_none());
    }

    #[test]
    fn the_four_ways_of_linking_and_their_language() {
        // In private: with or without the prefix, in English or in French.
        for (t, lang) in [
            ("lier", Lang::Fr),
            ("!lier", Lang::Fr),
            ("link", Lang::En),
            ("!link", Lang::En),
            ("  !LIER ", Lang::Fr),
        ] {
            let p = parse(t, "!", true).unwrap();
            assert_eq!((p.command, p.lang), (Command::Link, lang), "{t}");
        }
        // In a place: the prefix says it is a command.
        assert_eq!(parse("!lier", "!", false).unwrap().command, Command::Link);
        assert_eq!(parse("!link", "!", false).unwrap().lang, Lang::En);
        assert!(parse("lier", "!", false).is_none());
        assert_eq!(Lang::named("fr-FR"), Some(Lang::Fr));
        assert_eq!(Lang::named("en"), Some(Lang::En));
        assert_eq!(Lang::named("auto"), None);
    }

    #[test]
    fn every_sentence_exists_in_both_languages() {
        let mut keys = std::collections::BTreeSet::new();
        for s in Say::ALL {
            assert!(!say(s, Lang::En).is_empty() && say(s, Lang::En) != say(s, Lang::Fr));
            assert!(keys.insert(s.key()));
        }
        assert_eq!(fill("a {x} b {x}", &[("x", "1")]), "a 1 b 1");
        for c in Command::ALL {
            assert!(!c.summary(Lang::Fr).is_empty() && !c.slash().is_empty());
        }
    }
}
