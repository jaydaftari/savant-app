//! Telegram itself, through grammers (MTProto): signing in, the saved session, and reading chats
//! and messages for [`super::sync`].

use std::net::{SocketAddrV4, SocketAddrV6};
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use grammers_client::client::{LoginToken, PasswordToken};
use grammers_client::media::Media as TgMedia;
use grammers_client::message::Message;
use grammers_client::peer::{Peer, User};
use grammers_client::sender::ConnectionParams;
use grammers_client::{Client, InvocationError, SenderPool, SignInError, tl};
use grammers_session::storages::MemorySession;
use grammers_session::types::{DcOption, PeerRef};
use grammers_session::{Session, SessionData};
use savant_core::TelegramApp;
use serde::{Deserialize, Serialize};
use tokio::task::JoinHandle;

use super::text::{Action, Entity, Incoming, Media, Style};
use super::{Chat, Kind, Source};
use crate::{Error, Result};

/// The part of a session worth keeping: which datacenter the account lives in, and the keys made
/// with Telegram's datacenters (the one there is the sign-in). Kept in the keychain as JSON.
#[derive(Debug, Serialize, Deserialize, PartialEq)]
struct Saved {
    home_dc: i32,
    dcs: Vec<SavedDc>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
struct SavedDc {
    id: i32,
    ipv4: String,
    ipv6: String,
    /// Base64.
    auth_key: String,
}

fn save(session: &MemorySession) -> Result<String> {
    let home_dc = session.home_dc_id().map_err(|e| Error::Service(e.to_string()))?;
    let mut dcs = Vec::new();
    for id in 1..=5 {
        if let Some(DcOption { id, ipv4, ipv6, auth_key: Some(key) }) =
            session.dc_option(id).map_err(|e| Error::Service(e.to_string()))?
        {
            dcs.push(SavedDc { id, ipv4: ipv4.to_string(), ipv6: ipv6.to_string(), auth_key: STANDARD.encode(key) });
        }
    }
    serde_json::to_string(&Saved { home_dc, dcs }).map_err(|e| Error::Service(e.to_string()))
}

fn restore(saved: &str) -> Result<MemorySession> {
    let damaged = || Error::Expired("Telegram");
    let saved: Saved = serde_json::from_str(saved).map_err(|_| damaged())?;
    let mut data = SessionData { home_dc: saved.home_dc, ..SessionData::default() };
    for dc in saved.dcs {
        let key: [u8; 256] = STANDARD.decode(&dc.auth_key).ok().and_then(|k| k.try_into().ok()).ok_or_else(damaged)?;
        let ipv4: SocketAddrV4 = dc.ipv4.parse().map_err(|_| damaged())?;
        let ipv6: SocketAddrV6 = dc.ipv6.parse().map_err(|_| damaged())?;
        data.dc_options.insert(dc.id, DcOption { id: dc.id, ipv4, ipv6, auth_key: Some(key) });
    }
    Ok(MemorySession::from(data))
}

/// A connection to Telegram: the client, and the task that keeps its network connection going
/// (it ends when this is dropped).
struct Connection {
    client: Client,
    session: Arc<MemorySession>,
    runner: JoinHandle<()>,
}

impl Connection {
    fn open(app: &TelegramApp, session: MemorySession) -> Self {
        let session = Arc::new(session);
        let params = ConnectionParams {
            device_model: "Savant".into(),
            app_version: env!("CARGO_PKG_VERSION").into(),
            ..ConnectionParams::default()
        };
        let SenderPool { runner, handle, .. } =
            SenderPool::with_configuration(Arc::clone(&session), app.api_id, params);
        let client = Client::new(handle);
        let runner = tokio::spawn(runner.run());
        Self { client, session, runner }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.runner.abort();
    }
}

/// A sign-in in progress: Telegram has sent a code, and next it wants the code (then perhaps the
/// two-step verification password). Hold on to it between the steps.
pub struct SignIn {
    connection: Connection,
    wants: Wants,
}

enum Wants {
    Code(LoginToken),
    Password(Box<PasswordToken>),
    /// While the password is checked (the check takes the token).
    Checking,
    Done(Box<User>),
}

/// Where a sign-in is after a step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    SignedIn,
    /// The account has two-step verification: its password is next. `hint` is the one it was given.
    Password {
        hint: Option<String>,
    },
}

impl SignIn {
    /// Asks Telegram to send a login code to the account with this phone number.
    pub(crate) async fn start(app: &TelegramApp, phone: &str) -> Result<Self> {
        let phone: String = phone.chars().filter(|c| c.is_ascii_digit() || *c == '+').collect();
        if phone.trim_start_matches('+').len() < 6 {
            return Err(Error::SignInAt(
                "Telegram",
                "enter your phone number with its country code, like +1 555 010 0100".into(),
            ));
        }
        let connection = Connection::open(app, MemorySession::default());
        let token = connection.client.request_login_code(&phone, &app.api_hash).await.map_err(sign_in_error)?;
        Ok(Self { connection, wants: Wants::Code(token) })
    }

    /// Gives the code Telegram sent (to your Telegram app, or by text message).
    pub async fn code(&mut self, code: &str) -> Result<Step> {
        let Wants::Code(token) = &self.wants else {
            return Err(Error::SignInAt("Telegram", "the code was given already".into()));
        };
        let code: String = code.chars().filter(char::is_ascii_digit).collect();
        match self.connection.client.sign_in(token, &code).await {
            Ok(user) => self.wants = Wants::Done(Box::new(user)),
            Err(SignInError::PasswordRequired(token)) => self.wants = Wants::Password(Box::new(token)),
            Err(e) => return Err(sign_in_failed(e)),
        }
        Ok(self.step())
    }

    /// Gives the two-step verification password.
    pub async fn password(&mut self, password: &str) -> Result<Step> {
        let wants = std::mem::replace(&mut self.wants, Wants::Checking);
        let Wants::Password(token) = wants else {
            self.wants = wants;
            return Err(Error::SignInAt("Telegram", "no password is needed now".into()));
        };
        match self.connection.client.check_password(*token, password.trim_end_matches(['\r', '\n'])).await {
            Ok(user) => self.wants = Wants::Done(Box::new(user)),
            Err(SignInError::InvalidPassword(token)) => {
                self.wants = Wants::Password(Box::new(token));
                return Err(Error::SignInAt("Telegram", "that password isn't right".into()));
            }
            Err(e) => return Err(sign_in_failed(e)),
        }
        Ok(self.step())
    }

    /// Where the sign-in is after a step that went through.
    fn step(&self) -> Step {
        match &self.wants {
            Wants::Password(token) => Step::Password { hint: token.hint().map(str::to_owned) },
            _ => Step::SignedIn,
        }
    }

    /// Once signed in: the account's name to file it under, and its session to keep.
    pub(crate) fn finish(self) -> Result<(String, String)> {
        let Wants::Done(user) = &self.wants else {
            return Err(Error::SignInAt("Telegram", "the sign-in isn't finished yet".into()));
        };
        let account = savant_core::ingest::telegram::live_account(
            user.username(),
            user.first_name(),
            user.last_name(),
            user.phone(),
        )
        .unwrap_or_else(|| format!("{}", user.id().bare_id().unwrap_or_default()));
        Ok((account, save(&self.connection.session)?))
    }
}

fn sign_in_failed(e: SignInError) -> Error {
    match e {
        SignInError::InvalidCode => {
            Error::SignInAt("Telegram", "that code isn't right — check the latest one Telegram sent".into())
        }
        SignInError::SignUpRequired => Error::SignInAt(
            "Telegram",
            "there's no Telegram account with that number — make one in the Telegram app first".into(),
        ),
        SignInError::InvalidPassword(_) => Error::SignInAt("Telegram", "that password isn't right".into()),
        SignInError::PasswordRequired(_) => {
            Error::SignInAt("Telegram", "your two-step verification password is needed".into())
        }
        SignInError::Other(e) => sign_in_error(e),
    }
}

fn sign_in_error(e: InvocationError) -> Error {
    match &e {
        InvocationError::Rpc(rpc) => match rpc.name.as_str() {
            "PHONE_NUMBER_INVALID" | "PHONE_NUMBER_BANNED" => Error::SignInAt(
                "Telegram",
                "Telegram doesn't know that number — enter it with its country code, like +1 555 010 0100".into(),
            ),
            "PHONE_CODE_EXPIRED" => Error::SignInAt(
                "Telegram",
                "that code has expired — start again for a new one (Telegram also cancels a code that was sent on in a chat)".into(),
            ),
            "PHONE_CODE_INVALID" | "PHONE_CODE_EMPTY" => {
                Error::SignInAt("Telegram", "that code isn't right — check the latest one Telegram sent".into())
            }
            "API_ID_INVALID" | "API_ID_PUBLISHED_FLOOD" => Error::SignInAt(
                "Telegram",
                "Telegram didn't accept this copy of Savant's app — set up your own with savant telegram setup".into(),
            ),
            _ => service_error(e),
        },
        _ => service_error(e),
    }
}

/// What Telegram said, as one of Savant's errors.
fn service_error(e: InvocationError) -> Error {
    match e {
        InvocationError::Rpc(rpc) => match rpc.name.as_str() {
            "FLOOD_WAIT" | "FLOOD_PREMIUM_WAIT" | "SLOWMODE_WAIT" => {
                Error::SlowDown("Telegram", u64::from(rpc.value.unwrap_or(60)))
            }
            "AUTH_KEY_UNREGISTERED"
            | "AUTH_KEY_INVALID"
            | "AUTH_KEY_PERM_EMPTY"
            | "SESSION_REVOKED"
            | "SESSION_EXPIRED"
            | "USER_DEACTIVATED"
            | "USER_DEACTIVATED_BAN" => Error::Expired("Telegram"),
            "CHANNEL_PRIVATE" | "CHAT_FORBIDDEN" | "CHANNEL_INVALID" | "CHAT_ID_INVALID" => {
                Error::Missing("Telegram no longer lets this account read it".into())
            }
            _ => Error::Service(format!("Telegram said {} ({})", rpc.name, rpc.code)),
        },
        InvocationError::Io(e) => Error::Unreachable("Telegram", e.to_string()),
        other => Error::Unreachable("Telegram", other.to_string()),
    }
}

/// Ends a saved session on Telegram's side, so it leaves the account's list of devices.
pub(crate) async fn sign_out(app: &TelegramApp, saved: &str) -> Result<()> {
    let connection = Connection::open(app, restore(saved)?);
    connection.client.sign_out().await.map_err(service_error)?;
    Ok(())
}

/// Telegram, signed in with a saved session, as a [`Source`] of chats and messages.
pub(crate) struct Telegram {
    connection: Connection,
    /// Each chat's address, by [`Chat::handle`].
    peers: std::sync::Mutex<Vec<PeerRef>>,
}

impl Telegram {
    /// Opens the session kept in the keychain. A sign-in Telegram no longer knows is `Expired`.
    pub(crate) async fn open(app: &TelegramApp, saved: &str) -> Result<Self> {
        let connection = Connection::open(app, restore(saved)?);
        if !connection.client.is_authorized().await.map_err(service_error)? {
            return Err(Error::Expired("Telegram"));
        }
        Ok(Self { connection, peers: std::sync::Mutex::new(Vec::new()) })
    }

    fn peer(&self, chat: &Chat) -> Result<PeerRef> {
        let peers = self.peers.lock().map_err(|_| Error::Service("the chat list is damaged".into()))?;
        peers.get(chat.handle).copied().ok_or_else(|| Error::Service(format!("{} isn't in the chat list", chat.name)))
    }

    async fn page(&self, chat: &Chat, reverse: bool, offset: i32, limit: usize) -> Result<Vec<Incoming>> {
        let peer = self.peer(chat)?;
        let mut messages = self.connection.client.iter_messages(peer).reverse(reverse).offset_id(offset).limit(limit);
        let mut out = Vec::new();
        while let Some(message) = messages.next().await.map_err(service_error)? {
            out.push(incoming(&message));
        }
        Ok(out)
    }
}

impl Source for Telegram {
    async fn chats(&self) -> Result<Vec<Chat>> {
        let mut dialogs = self.connection.client.iter_dialogs();
        let mut chats = Vec::new();
        let mut peers = Vec::new();
        while let Some(dialog) = dialogs.next().await.map_err(service_error)? {
            let peer = dialog.peer();
            let Some(id) = peer.id().bare_id() else { continue };
            let (name, kind) = match peer {
                Peer::User(user) if user.is_self() => ("Saved Messages".to_owned(), Kind::Saved),
                Peer::User(user) => (user.full_name(), if user.is_bot() { Kind::Bot } else { Kind::Personal }),
                Peer::Group(group) => {
                    let kind = match (group.is_megagroup(), group.username().is_some()) {
                        (false, _) => Kind::PrivateGroup,
                        (true, false) => Kind::PrivateSupergroup,
                        (true, true) => Kind::PublicSupergroup,
                    };
                    (group.title().unwrap_or_default().to_owned(), kind)
                }
                Peer::Channel(channel) => (
                    channel.title().to_owned(),
                    if channel.username().is_some() { Kind::PublicChannel } else { Kind::PrivateChannel },
                ),
            };
            chats.push(Chat {
                id,
                name,
                kind,
                top: dialog.last_message.as_ref().map(Message::id),
                handle: peers.len(),
            });
            peers.push(dialog.peer_ref());
        }
        *self.peers.lock().map_err(|_| Error::Service("the chat list is damaged".into()))? = peers;
        Ok(chats)
    }

    async fn newer(&self, chat: &Chat, after: i32, limit: usize) -> Result<Vec<Incoming>> {
        self.page(chat, true, after, limit).await
    }

    async fn older(&self, chat: &Chat, before: i32, limit: usize) -> Result<Vec<Incoming>> {
        self.page(chat, false, before, limit).await
    }
}

/// A grammers message as an [`Incoming`] one.
fn incoming(m: &Message) -> Incoming {
    let sender = match m.sender() {
        Some(Peer::User(user)) => Some(user.full_name()),
        Some(peer) => peer.name().map(str::to_owned),
        None => m.peer().and_then(Peer::name).map(str::to_owned).filter(|_| m.post()),
    };
    let forwarded_from = m
        .forward_header()
        .map(|tl::enums::MessageFwdHeader::Header(h)| h.from_name.or(h.post_author).unwrap_or_default());
    Incoming {
        id: m.id(),
        at: m.date().timestamp(),
        sender: sender.filter(|s| !s.trim().is_empty()),
        text: m.text().to_owned(),
        entities: m.fmt_entities().map(|list| list.iter().filter_map(entity).collect()).unwrap_or_default(),
        forwarded_from,
        reply_to: m.reply_to_message_id(),
        media: m.media().and_then(|media| media_of(&media)),
        action: m.action().map(|a| action_of(a, m.sender_id())),
    }
}

fn entity(e: &tl::enums::MessageEntity) -> Option<Entity> {
    use tl::enums::MessageEntity as E;
    let (style, offset, length) = match e {
        E::Bold(e) => (Style::Bold, e.offset, e.length),
        E::Italic(e) => (Style::Italic, e.offset, e.length),
        E::Strike(e) => (Style::Strike, e.offset, e.length),
        E::Code(e) => (Style::Code, e.offset, e.length),
        E::Pre(e) => (Style::Pre(e.language.clone()), e.offset, e.length),
        E::TextUrl(e) => (Style::Link(e.url.clone()), e.offset, e.length),
        E::Blockquote(e) => (Style::Quote, e.offset, e.length),
        _ => return None,
    };
    Some(Entity { style, offset: usize::try_from(offset).ok()?, length: usize::try_from(length).ok()? })
}

fn media_of(media: &TgMedia) -> Option<Media> {
    let seconds = |s: f64| (s.is_finite() && s >= 0.0).then(|| s.round() as u32);
    Some(match media {
        TgMedia::Photo(_) => Media::Photo,
        TgMedia::Sticker(sticker) => Media::Sticker { emoji: sticker.emoji().to_owned() },
        TgMedia::Document(doc) => {
            let attributes = match &doc.raw.document {
                Some(tl::enums::Document::Document(d)) => d.attributes.clone(),
                _ => Vec::new(),
            };
            let mut voice = None;
            let mut round = None;
            let mut video = None;
            let mut gif = false;
            for attribute in &attributes {
                match attribute {
                    tl::enums::DocumentAttribute::Audio(a) if a.voice => voice = Some(u32::try_from(a.duration).ok()),
                    tl::enums::DocumentAttribute::Video(v) if v.round_message => round = Some(seconds(v.duration)),
                    tl::enums::DocumentAttribute::Video(v) => video = Some(seconds(v.duration)),
                    tl::enums::DocumentAttribute::Animated => gif = true,
                    _ => {}
                }
            }
            let name = doc.name().map(str::to_owned).filter(|n| !n.trim().is_empty());
            let length = doc.duration().and_then(seconds);
            if let Some(seconds) = voice {
                Media::Voice { seconds }
            } else if let Some(seconds) = round {
                Media::VideoMessage { seconds }
            } else if gif {
                Media::Gif
            } else if let Some(seconds) = video {
                Media::Video { name, seconds }
            } else if doc.audio_title().is_some() || doc.performer().is_some() {
                Media::Audio {
                    performer: doc.performer().map(str::to_owned),
                    title: doc.audio_title().map(str::to_owned),
                    seconds: length,
                }
            } else {
                Media::File { name }
            }
        }
        TgMedia::Contact(c) => Media::Contact {
            first: c.first_name().to_owned(),
            last: c.last_name().to_owned(),
            phone: c.phone_number().to_owned(),
        },
        TgMedia::Poll(poll) => {
            let text = |t: &tl::enums::TextWithEntities| match t {
                tl::enums::TextWithEntities::Entities(t) => t.text.clone(),
            };
            Media::Poll {
                question: text(poll.question()),
                answers: poll
                    .iter_answers()
                    .map(|a| match a {
                        tl::enums::PollAnswer::Answer(a) => text(&a.text),
                        tl::enums::PollAnswer::InputPollAnswer(a) => text(&a.text),
                    })
                    .collect(),
            }
        }
        TgMedia::Geo(geo) => Media::Place { title: None, latitude: geo.latitue(), longitude: geo.longitude() },
        TgMedia::Venue(venue) => {
            let geo = venue.geo.as_ref()?;
            Media::Place { title: Some(venue.title().to_owned()), latitude: geo.latitue(), longitude: geo.longitude() }
        }
        _ => return None,
    })
}

fn action_of(action: &tl::enums::MessageAction, sender: Option<grammers_session::types::PeerId>) -> Action {
    use tl::enums::MessageAction as A;
    let sender = sender.and_then(|s| s.bare_id());
    match action {
        A::ChatCreate(a) => Action::CreatedGroup(a.title.clone()),
        A::ChannelCreate(a) => Action::CreatedChannel(a.title.clone()),
        A::ChatEditTitle(a) => Action::Renamed(a.title.clone()),
        A::ChatEditPhoto(_) => Action::ChangedPhoto,
        A::ChatDeletePhoto => Action::RemovedPhoto,
        A::ChatAddUser(a) if a.users.len() == 1 && Some(a.users[0]) == sender => Action::Joined,
        A::ChatAddUser(a) => Action::Added(a.users.len()),
        A::ChatDeleteUser(a) if Some(a.user_id) == sender => Action::Left,
        A::ChatDeleteUser(_) => Action::Removed,
        A::ChatJoinedByLink(_) | A::ChatJoinedByRequest => Action::JoinedByLink,
        A::ChatMigrateTo(_) | A::ChannelMigrateFrom(_) => Action::Upgraded,
        A::PinMessage => Action::Pinned,
        A::HistoryClear => Action::ClearedHistory,
        A::ContactSignUp => Action::JoinedTelegram,
        A::ScreenshotTaken => Action::Screenshot,
        A::PhoneCall(a) => Action::Call {
            seconds: a.duration.and_then(|d| u32::try_from(d).ok()),
            missed: matches!(a.reason, Some(tl::enums::PhoneCallDiscardReason::Missed)),
        },
        A::GroupCall(a) => Action::Call { seconds: a.duration.and_then(|d| u32::try_from(d).ok()), missed: false },
        other => Action::Other(action_name(other)),
    }
}

/// An unfamiliar notice's kind in words: `MessageActionGiftPremium` → "gift premium".
fn action_name(action: &tl::enums::MessageAction) -> String {
    let debug = format!("{action:?}");
    let name = debug.split(['(', ' ', '{']).next().unwrap_or_default();
    let mut words = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_ascii_uppercase() && i > 0 {
            words.push(' ');
        }
        words.push(c.to_ascii_lowercase());
    }
    if words.is_empty() { "did something".into() } else { words }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_session_comes_back_the_same() {
        let session = MemorySession::from(SessionData {
            home_dc: 4,
            dc_options: SessionData::default()
                .dc_options
                .into_iter()
                .map(|(id, mut dc)| {
                    if id == 4 {
                        dc.auth_key = Some([7; 256]);
                    }
                    (id, dc)
                })
                .collect(),
            ..SessionData::default()
        });
        let saved = save(&session).expect("save");
        let back = restore(&saved).expect("restore");
        assert_eq!(back.home_dc_id().expect("dc"), 4);
        assert_eq!(back.dc_option(4).expect("dc").and_then(|dc| dc.auth_key), Some([7; 256]));
        assert_eq!(save(&back).expect("save"), saved, "only the datacenters with a key are kept");
        let kept: Saved = serde_json::from_str(&saved).expect("json");
        assert_eq!(kept.dcs.len(), 1);
    }

    #[test]
    fn a_damaged_session_means_signing_in_again() {
        assert!(matches!(restore("not json"), Err(Error::Expired("Telegram"))));
        let short_key = r#"{"home_dc":2,"dcs":[{"id":2,"ipv4":"1.2.3.4:443","ipv6":"[::1]:443","auth_key":"AAAA"}]}"#;
        assert!(matches!(restore(short_key), Err(Error::Expired("Telegram"))));
    }
}
