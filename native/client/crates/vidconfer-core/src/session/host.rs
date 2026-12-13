//! The host side of a call: port of the host parts of apps/web/src/conference.ts.
//!
//! A session joined with a host link (with the host's private key and host token) issues
//! its own host certificate, admits guests (directly or through the waiting room), renews
//! their certificates, and signs room-state commands (lock, removal, end, waiting room,
//! chat and whiteboard rules, link renewal), mute requests and chat deletions, exactly like
//! the browser host. Browser guests cannot tell the difference.
//!
//! Commands the server has not confirmed yet stay in memory (`unsynced`) and are handed
//! over again after a reconnect, in order, like the browser's tab storage; unlike the
//! browser they are not kept across a restart of the app.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use serde_json::{Value, json};
use vidconfer_protocol::{
    self as proto, AdminAction, AdminCommand, Admission, AdmissionRequest, ChatMode, MuteTarget, Role, RoomState,
    WhiteboardMode,
};

use super::Session;
use crate::view::WaitingGuest;

pub const LOCKED_TEXT: &str = "Der Raum ist gesperrt. Wartende kommen erst herein, wenn du ihn wieder öffnest.";
pub const DENIED_RENEWED_TEXT: &str = "Abgelehnt. Der Einladungslink wurde erneuert: Der bisherige Link gilt nicht mehr. Wer noch nicht in der Konferenz ist, braucht den neuen Link unter „Einladen“.";
pub const RECOVERY_ERROR: &str =
    "Der aktuelle Gastgeberzustand konnte nicht wiederhergestellt werden. Bitte den neuesten Gastgeberlink verwenden.";
const MAX_WAITING: usize = 50;
/// Admin commands the server missed that a returning host may hand over with `auth`.
const MAX_CATCH_UP: usize = 50;

/// What the host does from the interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostCommand {
    Admit(String),
    AdmitAll,
    Deny(String),
    /// "Ablehnen und Link erneuern": denies and renews the invitation (`rotate`).
    DenyAndRenew(String),
    /// "Link erneuern" without anybody waiting.
    RenewLink,
    Lock(bool),
    Remove(String),
    End,
    WaitingRoom(bool),
    Chat(ChatMode),
    Whiteboard(WhiteboardMode),
    Mute(String),
    MuteAll,
    /// Deletes a chat message for everyone (by its key "peer:id").
    DeleteChat(String),
}

/// The room state a host session starts from: from the host-signed copy the server keeps
/// (or the state this device just created), or, without one, the unsigned server state
/// with its original fields, marked as unverified.
#[derive(Debug, Clone, PartialEq)]
pub struct HostStart {
    pub state: RoomState,
    pub verified: bool,
}

/// `resolveHostState(room, invite)` without a saved state of this device: a signed state
/// from the server is verified with the host key; otherwise the unsigned state is used with
/// its original fields only, marked as unverified.
pub fn resolve_host_state(body: &Value, invite: &proto::Invite) -> Result<HostStart, String> {
    if let Some(token) = body.get("stateToken").and_then(Value::as_str) {
        return proto::verify_room_state(token, &invite.host_public, &invite.room_id)
            .map(|state| HostStart { state, verified: true })
            .map_err(|_| RECOVERY_ERROR.to_owned());
    }
    let raw = body.get("state").ok_or(RECOVERY_ERROR)?;
    let state = RoomState::from_value(raw).ok_or(RECOVERY_ERROR)?;
    if state.version == 0 {
        return Ok(HostStart { state: RoomState::default(), verified: false });
    }
    Ok(HostStart {
        state: RoomState {
            version: state.version,
            locked: state.locked,
            ended: state.ended,
            revoked: state.revoked,
            ..Default::default()
        },
        verified: false,
    })
}

struct Signed {
    token: String,
    state: String,
    at: Instant,
}

pub(super) struct Host {
    /// Admissions this host issued, by participant.
    issued: HashMap<String, Admission>,
    /// Guests waiting for a decision, in arrival order, with the time they arrived (ms).
    waiting: Vec<(AdmissionRequest, i64)>,
    denied: HashSet<String>,
    /// Commands the server has not confirmed yet, oldest first.
    unsynced: Vec<AdminCommand>,
    /// The access token the server held before the first of them.
    access_base: String,
    /// Signatures of unconfirmed commands by version, reused while fresh (20 s).
    signed: HashMap<i64, Signed>,
    /// The newest version the current relay connection has.
    flushed: i64,
    /// Version of a state restored without host signature, until a signed newer one.
    pub(super) unverified_version: Option<i64>,
}

impl Host {
    pub(super) fn new(start: &HostStart) -> Host {
        Host {
            issued: HashMap::new(),
            waiting: Vec::new(),
            denied: HashSet::new(),
            unsynced: Vec::new(),
            access_base: String::new(),
            signed: HashMap::new(),
            flushed: 0,
            unverified_version: (!start.verified).then_some(start.state.version),
        }
    }
}

/// The command `send_admin` signs: the current state with the next version and the change.
pub fn next_command(
    current: &RoomState,
    room: &str,
    action: AdminAction,
    target: Option<&str>,
    settings: impl FnOnce(&mut RoomState),
) -> AdminCommand {
    let mut state = current.clone();
    settings(&mut state);
    state.version = current.version + 1;
    match action {
        AdminAction::Lock => state.locked = true,
        AdminAction::Unlock => state.locked = false,
        AdminAction::End => state.ended = true,
        AdminAction::Remove => {
            if let Some(target) = target {
                if !state.revoked.iter().any(|r| r == target) {
                    state.revoked.push(target.to_owned());
                }
            }
        }
        _ => {}
    }
    AdminCommand {
        state,
        room: room.to_owned(),
        action,
        target: target.map(str::to_owned),
        access_token: None,
        secret_hash: None,
    }
}

impl Session {
    pub(super) fn is_host(&self) -> bool {
        self.host.is_some()
    }

    pub(super) fn role(&self) -> Role {
        if self.is_host() { Role::Host } else { Role::Guest }
    }

    fn me_as_request(&self) -> AdmissionRequest {
        let me = &self.cfg.identity;
        AdmissionRequest { peer: me.id.clone(), session: me.session.clone(), name: me.name.clone(), key: me.public_key.clone() }
    }

    fn state_or_default(&self) -> RoomState {
        self.room_state.clone().unwrap_or_default()
    }

    /// The host issues its own certificate with the current room state (on `hello` and on
    /// every renewal).
    pub(super) async fn host_certificate(&mut self) -> Result<(), String> {
        let certificate = proto::issue_admission(
            &self.cfg.link.invite,
            &self.me_as_request(),
            Role::Host,
            &self.state_or_default(),
            self.cfg.expires_at,
        )
        .map_err(|e| e.to_string())?;
        self.install_certificate(&certificate).await
    }

    /// The part of `auth` that hands over unconfirmed commands (`handover()`).
    pub(super) fn handover(&mut self, auth: &mut Value) {
        if self.host.as_ref().is_none_or(|h| h.unsynced.is_empty()) {
            return;
        }
        let commands: Vec<AdminCommand> =
            self.host.as_ref().map(|h| h.unsynced.iter().take(MAX_CATCH_UP).cloned().collect()).unwrap_or_default();
        let mut entries = Vec::new();
        let mut size = 0;
        for command in &commands {
            let Ok((token, state)) = self.sign_command(command) else { break };
            size += token.len() + state.len();
            if size > 100_000 {
                break;
            }
            entries.push(json!({ "token": token, "state": state }));
        }
        let base = self.host.as_ref().map(|h| h.access_base.clone()).unwrap_or_default();
        auth["admin"] = Value::Array(entries);
        auth["accessBase"] = base.into();
    }

    fn sign_command(&mut self, command: &AdminCommand) -> Result<(String, String), String> {
        let host = self.host.as_mut().ok_or("no host")?;
        if let Some(s) = host.signed.get(&command.state.version) {
            if s.at.elapsed().as_secs() < 20 {
                return Ok((s.token.clone(), s.state.clone()));
            }
        }
        let token = proto::sign_admin(&self.cfg.link.invite, command).map_err(|e| e.to_string())?;
        let state = proto::sign_room_state(&self.cfg.link.invite, &command.state).map_err(|e| e.to_string())?;
        host.signed.insert(command.state.version, Signed { token: token.clone(), state: state.clone(), at: Instant::now() });
        Ok((token, state))
    }

    /// The server holds `version`: commands up to it need not be handed over again.
    pub(super) fn server_has(&mut self, version: i64) {
        let Some(host) = self.host.as_mut() else { return };
        for c in host.unsynced.iter().filter(|c| c.state.version <= version) {
            if matches!(c.action, AdminAction::Remove | AdminAction::Rotate) {
                if let Some(token) = &c.access_token {
                    host.access_base = token.clone();
                }
            }
        }
        host.unsynced.retain(|c| c.state.version > version);
        host.signed.retain(|v, _| *v > version);
    }

    /// A new relay connection holds `version`; commands signed since follow in order.
    pub(super) async fn resume_admin(&mut self, version: i64) {
        if let Some(host) = self.host.as_mut() {
            host.flushed = version;
        }
        self.server_has(version);
        self.flush_admin().await;
    }

    async fn flush_admin(&mut self) {
        let commands: Vec<AdminCommand> = self.host.as_ref().map(|h| h.unsynced.clone()).unwrap_or_default();
        for command in commands {
            let flushed = self.host.as_ref().map(|h| h.flushed).unwrap_or(i64::MAX);
            if !self.signal_online || command.state.version <= flushed {
                continue;
            }
            let Ok((token, state)) = self.sign_command(&command) else { return };
            self.send(json!({ "type": "admin", "token": token, "state": state })).await;
            if let Some(host) = self.host.as_mut() {
                host.flushed = command.state.version;
            }
        }
    }

    /// `sendAdmin(action, target, settings)`: signs the next room state, passes it to the
    /// participants and the server and applies it here.
    pub(super) async fn send_admin(
        &mut self,
        action: AdminAction,
        target: Option<String>,
        settings: impl FnOnce(&mut RoomState),
    ) -> Result<(), String> {
        if !self.is_host() || self.stop.is_some() {
            return Ok(());
        }
        let mut command =
            next_command(&self.state_or_default(), &self.cfg.link.invite.room_id, action, target.as_deref(), settings);
        let mut new_secret = None;
        if (action == AdminAction::Remove && target.is_some()) || action == AdminAction::Rotate {
            command.access_token = Some(proto::random_secret());
            let secret = proto::random_secret();
            command.secret_hash = Some(proto::secret_hash(&secret));
            new_secret = Some(secret);
        }
        let (token, _) = self.sign_command(&command)?;
        // Exclude the removed endpoint before sharing updated invitation material.
        if let Some(target) = &target {
            self.revoked.insert(target.clone());
            if let Some(host) = self.host.as_mut() {
                host.issued.remove(target);
            }
            self.remove_peer(target);
            self.publish();
        }
        self.send_control(&token, new_secret.as_deref(), None, target.as_deref());
        if let Some(host) = self.host.as_mut() {
            if host.unsynced.is_empty() {
                host.access_base = self.cfg.link.invite.access_token.clone();
            }
            host.unsynced.push(command);
        }
        self.flush_admin().await;
        self.accept_admin(&token, new_secret.as_deref()).await
    }

    // ------------------------------------------------------------------ admission

    /// The earlier admission of the same participant, session and session key, if any.
    fn admitted_session(&self, request: &AdmissionRequest) -> Option<&Admission> {
        let known = self.host.as_ref()?.issued.get(&request.peer)?;
        (known.session == request.session && known.key.same_key(&request.key)).then_some(known)
    }

    /// A guest asks to be admitted (`admit` from the relay).
    pub(super) async fn host_admit_request(&mut self, from: &str, proof: &str) -> Result<(), String> {
        let state = self.state_or_default();
        if state.locked || state.ended {
            return Ok(());
        }
        let request = proto::verify_invitation_proof(proof, &self.cfg.link.invite).map_err(|e| e.to_string())?;
        if request.peer != from
            || state.revoked.contains(&request.peer)
            || self.host.as_ref().is_some_and(|h| h.denied.contains(&request.peer))
        {
            return Ok(());
        }
        // A returning guest keeps the name it was admitted with; only new sessions wait.
        if let Some(name) = self.admitted_session(&request).map(|a| a.name.clone()) {
            self.admit_guest(AdmissionRequest { name, ..request }).await?;
        } else if state.waiting_room_on() {
            self.enqueue_waiting(request).await;
        } else {
            self.admit_guest(request).await?;
        }
        Ok(())
    }

    /// A guest renews its certificate (`renew` from the relay); never to the waiting room.
    pub(super) async fn host_renew_request(&mut self, from: &str, token: &str, certificate: &str) -> Result<(), String> {
        if self.revoked.contains(from) {
            return Ok(());
        }
        let invite = &self.cfg.link.invite;
        let previous = proto::verify_renewable_admission(certificate, &invite.host_public, &invite.room_id)
            .map_err(|e| e.to_string())?;
        if previous.peer != from || previous.role != Role::Guest {
            return Ok(());
        }
        proto::verify_renewal(token, &previous).map_err(|e| e.to_string())?;
        let request = AdmissionRequest {
            peer: previous.peer.clone(),
            session: previous.session.clone(),
            name: previous.name.clone(),
            key: previous.key.clone(),
        };
        self.issue_for(&request).await
    }

    async fn issue_for(&mut self, request: &AdmissionRequest) -> Result<(), String> {
        let invite = &self.cfg.link.invite;
        let certificate =
            proto::issue_admission(invite, request, Role::Guest, &self.state_or_default(), self.cfg.expires_at)
                .map_err(|e| e.to_string())?;
        let admission =
            proto::verify_admission(&certificate, &invite.host_public, &invite.room_id).map_err(|e| e.to_string())?;
        if let Some(host) = self.host.as_mut() {
            host.issued.insert(request.peer.clone(), admission);
        }
        self.drop_waiting(&request.peer);
        self.send(json!({ "type": "certificate", "to": request.peer, "certificate": certificate })).await;
        Ok(())
    }

    /// A locked or ended room admits nobody, including guests in the waiting room.
    async fn admit_guest(&mut self, request: AdmissionRequest) -> Result<bool, String> {
        let state = self.state_or_default();
        if state.locked || state.ended || state.revoked.contains(&request.peer) {
            return Ok(false);
        }
        self.issue_for(&request).await?;
        Ok(true)
    }

    async fn enqueue_waiting(&mut self, request: AdmissionRequest) {
        let Some(host) = self.host.as_mut() else { return };
        let known = host.waiting.iter().position(|(r, _)| r.peer == request.peer);
        if known.is_none() && host.waiting.len() >= MAX_WAITING {
            return;
        }
        let name = request.name.clone();
        match known {
            Some(i) => host.waiting[i].0 = request.clone(),
            None => host.waiting.push((request.clone(), proto::now_ms())),
        }
        // Unsigned on purpose: it only tells the guest to keep waiting.
        self.send(json!({ "type": "waiting", "to": request.peer })).await;
        if known.is_none() {
            self.publish_waiting();
            self.notify(format!("{name} wartet im Warteraum."));
        }
    }

    pub(super) fn drop_waiting(&mut self, id: &str) {
        let Some(host) = self.host.as_mut() else { return };
        let before = host.waiting.len();
        host.waiting.retain(|(r, _)| r.peer != id);
        if host.waiting.len() != before {
            self.publish_waiting();
        }
    }

    fn publish_waiting(&self) {
        let waiting: Vec<WaitingGuest> = self
            .host
            .as_ref()
            .map(|h| {
                h.waiting.iter().map(|(r, since)| WaitingGuest { id: r.peer.clone(), name: r.name.clone(), since: *since }).collect()
            })
            .unwrap_or_default();
        self.shared.update(|v| v.waiting = waiting);
    }

    async fn admit_waiting(&mut self, id: &str) {
        let Some(request) =
            self.host.as_ref().and_then(|h| h.waiting.iter().find(|(r, _)| r.peer == id)).map(|(r, _)| r.clone())
        else {
            return;
        };
        if self.locked() {
            self.notify(LOCKED_TEXT);
            return;
        }
        if self.admit_guest(request).await.is_err() {
            self.notify("Die Teilnahme konnte nicht bestätigt werden.");
        }
    }

    async fn admit_all_waiting(&mut self) {
        let ids: Vec<String> =
            self.host.as_ref().map(|h| h.waiting.iter().map(|(r, _)| r.peer.clone()).collect()).unwrap_or_default();
        if self.locked() {
            if !ids.is_empty() {
                self.notify(LOCKED_TEXT);
            }
            return;
        }
        for id in ids {
            self.admit_waiting(&id).await;
        }
    }

    async fn deny_waiting(&mut self, id: &str) {
        let waiting = self.host.as_ref().is_some_and(|h| h.waiting.iter().any(|(r, _)| r.peer == id));
        if !waiting {
            return;
        }
        if let Some(host) = self.host.as_mut() {
            host.denied.insert(id.to_owned());
        }
        self.drop_waiting(id);
        self.send(json!({ "type": "deny", "to": id })).await;
    }

    // ------------------------------------------------------------------ interface

    pub(super) async fn host_command(&mut self, command: HostCommand) {
        if !self.is_host() || self.stop.is_some() {
            return;
        }
        let result = match command {
            HostCommand::Admit(id) => {
                self.admit_waiting(&id).await;
                Ok(())
            }
            HostCommand::AdmitAll => {
                self.admit_all_waiting().await;
                Ok(())
            }
            HostCommand::Deny(id) => {
                self.deny_waiting(&id).await;
                Ok(())
            }
            HostCommand::DenyAndRenew(id) => {
                self.deny_waiting(&id).await;
                let result = self.send_admin(AdminAction::Rotate, None, |_| {}).await;
                if result.is_ok() && self.stop.is_none() {
                    self.notify(DENIED_RENEWED_TEXT);
                }
                result
            }
            HostCommand::RenewLink => {
                let result = self.send_admin(AdminAction::Rotate, None, |_| {}).await;
                if result.is_ok() {
                    self.notify("Der Einladungslink wurde erneuert. Der bisherige Link gilt nicht mehr.");
                }
                result
            }
            HostCommand::Lock(on) => {
                self.send_admin(if on { AdminAction::Lock } else { AdminAction::Unlock }, None, |_| {}).await
            }
            HostCommand::Remove(id) => {
                if self.peers.contains_key(&id) || self.host.as_ref().is_some_and(|h| h.issued.contains_key(&id)) {
                    self.send_admin(AdminAction::Remove, Some(id), |_| {}).await
                } else {
                    Ok(())
                }
            }
            HostCommand::End => self.send_admin(AdminAction::End, None, |_| {}).await,
            HostCommand::WaitingRoom(on) => {
                let result = self.send_admin(AdminAction::WaitingRoom, None, |s| s.waiting_room = Some(on)).await;
                // Switching it off opens the door for everyone waiting, unless locked.
                if result.is_ok() && !on && !self.state_or_default().waiting_room_on() {
                    self.admit_all_waiting().await;
                }
                result
            }
            HostCommand::Chat(mode) => {
                if mode == self.state_or_default().chat_mode() {
                    Ok(())
                } else {
                    self.send_admin(AdminAction::Chat, None, |s| s.chat = Some(mode)).await
                }
            }
            HostCommand::Whiteboard(mode) => {
                if mode == self.state_or_default().whiteboard_mode() {
                    Ok(())
                } else {
                    self.send_admin(AdminAction::Whiteboard, None, |s| s.whiteboard = Some(mode)).await
                }
            }
            HostCommand::Mute(id) => {
                self.mute_participant(&id);
                Ok(())
            }
            HostCommand::MuteAll => {
                self.mute_all();
                Ok(())
            }
            HostCommand::DeleteChat(key) => {
                self.delete_chat(&key);
                Ok(())
            }
        };
        if let Err(error) = result {
            self.protocol_error(format!("host action failed: {error}"));
            self.notify("Die Gastgeberaktion konnte nicht abgeschlossen werden.");
        }
        self.publish_flags();
    }

    /// Asks one participant's device to switch its microphone off (over its channel only).
    fn mute_participant(&mut self, id: &str) {
        let Some(peer) = self.peers.get(id) else { return };
        let name = peer.admission.name.clone();
        if self.revoked.contains(id) {
            return;
        }
        let target = MuteTarget::One { peer: id.to_owned(), session: peer.admission.session.clone() };
        let Ok(token) = proto::sign_mute(&self.cfg.link.invite, &target) else { return };
        let sent = self.send_to(id, &json!({ "type": "mute", "token": token }));
        self.notify(if sent {
            format!("{name} wird stummgeschaltet.")
        } else {
            format!("{name} ist gerade nicht direkt verbunden. Die Stummschaltung wurde nicht gesendet.")
        });
    }

    /// One signed request for all guests; the host's own microphone stays as it is.
    fn mute_all(&mut self) {
        let Ok(token) = proto::sign_mute(&self.cfg.link.invite, &MuteTarget::All) else { return };
        let sent = self.broadcast(&json!({ "type": "mute", "token": token }), None);
        let missed: Vec<String> = self
            .peers
            .iter()
            .filter(|(_, p)| !p.channel_open && p.infos.iter().any(|i| i.kind == proto::StreamKind::Audio && !i.muted))
            .map(|(_, p)| p.admission.name.clone())
            .collect();
        self.notify(if !missed.is_empty() {
            format!("Nicht direkt verbunden und daher nicht stummgeschaltet: {}.", missed.join(", "))
        } else if sent > 0 {
            "Alle Teilnehmer werden stummgeschaltet.".to_owned()
        } else {
            "Gerade ist niemand direkt verbunden. Die Stummschaltung wurde nicht gesendet.".to_owned()
        });
    }

    fn delete_chat(&mut self, key: &str) {
        let Some(entry) = self.chat.entries.iter().find(|e| e.key == key && !e.deleted).cloned() else { return };
        let Ok(token) = proto::sign_chat_deletion(&self.cfg.link.invite, &entry.from, &entry.id) else { return };
        self.mark_chat_deleted(key);
        self.broadcast(&json!({ "type": "chat-delete", "token": token }), None);
    }

    /// Host links and settings for the interface.
    pub(super) fn host_view(&self) -> Option<(String, bool, bool)> {
        let host = self.host.as_ref()?;
        let link = proto::invite_url(&self.cfg.link.invite, &self.cfg.link.origin, true).ok()?;
        let state = self.state_or_default();
        Some((link, state.waiting_room_on(), host.unverified_version.is_some()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_command_moves_the_state_on() {
        let base = RoomState { version: 4, waiting_room: Some(true), ..Default::default() };
        let lock = next_command(&base, "r", AdminAction::Lock, None, |_| {});
        assert_eq!((lock.state.version, lock.state.locked), (5, true));
        assert_eq!(lock.state.waiting_room, Some(true));
        let target = uuid::Uuid::new_v4().to_string();
        let remove = next_command(&base, "r", AdminAction::Remove, Some(&target), |_| {});
        assert_eq!(remove.state.revoked, vec![target.clone()]);
        assert_eq!(remove.target.as_deref(), Some(target.as_str()));
        let end = next_command(&base, "r", AdminAction::End, None, |_| {});
        assert!(end.state.ended);
        let chat = next_command(&base, "r", AdminAction::Chat, None, |s| s.chat = Some(ChatMode::Host));
        assert_eq!(chat.state.chat_mode(), ChatMode::Host);
        let off = next_command(&base, "r", AdminAction::WaitingRoom, None, |s| s.waiting_room = Some(false));
        assert!(!off.state.waiting_room_on());
        // P2P rooms keep the state without a media field.
        assert_eq!(off.state.media, None);
    }

    #[test]
    fn host_state_is_restored_from_the_signed_copy_or_marked_unverified() {
        let (public, private) = proto::create_host_keys();
        let invite = proto::Invite {
            room_id: uuid::Uuid::new_v4().to_string(),
            secret: proto::random_secret(),
            access_token: proto::random_secret(),
            host_public: public,
            host_token: Some(proto::random_secret()),
            host_private: Some(private),
        };
        let state = RoomState { version: 3, locked: true, waiting_room: Some(true), ..Default::default() };
        let token = proto::sign_room_state(&invite, &state).unwrap();
        let start = resolve_host_state(&json!({ "stateToken": token, "state": { "version": 9 } }), &invite).unwrap();
        assert_eq!(start, HostStart { state: state.clone(), verified: true });
        // A token of another room, or a forged one, is refused.
        let other = proto::Invite { room_id: uuid::Uuid::new_v4().to_string(), ..invite.clone() };
        assert!(resolve_host_state(&json!({ "stateToken": token }), &other).is_err());
        // Without a signed copy: the original fields only, unverified.
        let unsigned = json!({ "state": { "version": 5, "locked": false, "ended": false, "revoked": [], "chat": "off" } });
        let start = resolve_host_state(&unsigned, &invite).unwrap();
        assert!(!start.verified);
        assert_eq!(start.state.version, 5);
        assert_eq!(start.state.chat, None);
        assert!(resolve_host_state(&json!({}), &invite).is_err());
    }
}
