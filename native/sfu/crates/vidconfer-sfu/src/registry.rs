//! Session bookkeeping: which session belongs to which room, peer and control connection,
//! admission limits and who gets closed by `join` (replace), `kick`, `close-room` and the loss
//! of the control connection. Generic over the per-session value so it can be tested without
//! sockets or `Rtc` instances; the media loop stores its `Client` in it.

use std::sync::Arc;

use crate::control::CloseReason;

pub struct Entry<T> {
    pub sid: Arc<str>,
    pub room: Arc<str>,
    pub peer: Arc<str>,
    /// Control connection the session was created through.
    pub conn: u64,
    pub value: T,
}

/// A session that ended. `value` is `None` for a join that was refused before it was admitted.
pub struct Closed<T> {
    pub sid: Arc<str>,
    pub reason: CloseReason,
    pub value: Option<T>,
}

pub struct Registry<T> {
    entries: Vec<Entry<T>>,
    max_sessions: usize,
    max_room_size: usize,
}

impl<T> Registry<T> {
    pub fn new(max_sessions: usize, max_room_size: usize) -> Self {
        Registry {
            entries: vec![],
            max_sessions,
            max_room_size,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn room_len(&self, room: &str) -> usize {
        self.entries.iter().filter(|e| &*e.room == room).count()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Entry<T>> {
        self.entries.iter()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Entry<T>> {
        self.entries.iter_mut()
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.entries.iter_mut().map(|e| &mut e.value)
    }

    pub fn get(&self, sid: &str) -> Option<&Entry<T>> {
        self.entries.iter().find(|e| &*e.sid == sid)
    }

    pub fn get_mut(&mut self, sid: &str) -> Option<&mut Entry<T>> {
        self.entries.iter_mut().find(|e| &*e.sid == sid)
    }

    /// The session of `peer` in `room`, if any.
    pub fn find_peer_mut(&mut self, room: &str, peer: &str) -> Option<&mut Entry<T>> {
        self.entries
            .iter_mut()
            .find(|e| &*e.room == room && &*e.peer == peer)
    }

    /// Admits a new session or refuses it. Returns the sessions that ended because of this
    /// join (in the order they should be reported) and whether `sid` was admitted.
    ///
    /// - A `sid` that is already in use: the existing session is closed and the join refused,
    ///   both reported once as `rejected` (Node must never reuse a session id).
    /// - Capacity is checked as if an existing session of the same room+peer were already
    ///   gone; if the join is refused (`room-full`, effective limit `min(requested,
    ///   --max-room-size)`, or `server-full`) that existing session stays.
    /// - Otherwise an existing session of the same room+peer is closed (`replaced`).
    pub fn join(
        &mut self,
        conn: u64,
        sid: &str,
        room: &str,
        peer: &str,
        requested_room_size: Option<usize>,
        value: T,
    ) -> (Vec<Closed<T>>, bool) {
        if self.get(sid).is_some() {
            let closed = self.close_sid(sid, CloseReason::Rejected);
            return (closed.into_iter().collect(), false);
        }
        let replaced = self
            .entries
            .iter()
            .position(|e| &*e.room == room && &*e.peer == peer);
        let others_in_room = self.room_len(room) - usize::from(replaced.is_some());
        let others_total = self.entries.len() - usize::from(replaced.is_some());
        let room_limit = requested_room_size
            .unwrap_or(usize::MAX)
            .min(self.max_room_size);

        let refuse = |reason| Closed {
            sid: sid.into(),
            reason,
            value: None,
        };
        if others_in_room >= room_limit {
            return (vec![refuse(CloseReason::RoomFull)], false);
        }
        if others_total >= self.max_sessions {
            return (vec![refuse(CloseReason::ServerFull)], false);
        }

        let mut closed = vec![];
        if let Some(i) = replaced {
            closed.push(Self::closed(self.entries.remove(i), CloseReason::Replaced));
        }
        // Reuse the room's Arc so that every session of a room shares one allocation.
        let room: Arc<str> = self
            .entries
            .iter()
            .find(|e| &*e.room == room)
            .map(|e| e.room.clone())
            .unwrap_or_else(|| room.into());
        self.entries.push(Entry {
            sid: sid.into(),
            room,
            peer: peer.into(),
            conn,
            value,
        });
        (closed, true)
    }

    fn closed(e: Entry<T>, reason: CloseReason) -> Closed<T> {
        Closed {
            sid: e.sid,
            reason,
            value: Some(e.value),
        }
    }

    /// Removes every session for which `f` returns a reason.
    pub fn close_where(
        &mut self,
        mut f: impl FnMut(&mut Entry<T>) -> Option<CloseReason>,
    ) -> Vec<Closed<T>> {
        let mut closed = vec![];
        let mut i = 0;
        while i < self.entries.len() {
            if let Some(reason) = f(&mut self.entries[i]) {
                closed.push(Self::closed(self.entries.remove(i), reason));
            } else {
                i += 1;
            }
        }
        closed
    }

    pub fn close_sid(&mut self, sid: &str, reason: CloseReason) -> Option<Closed<T>> {
        let i = self.entries.iter().position(|e| &*e.sid == sid)?;
        Some(Self::closed(self.entries.remove(i), reason))
    }

    /// `kick`: every session of `peer` in `room` (there is at most one, but be thorough).
    pub fn kick(&mut self, room: &str, peer: &str) -> Vec<Closed<T>> {
        self.close_where(|e| (&*e.room == room && &*e.peer == peer).then_some(CloseReason::Kicked))
    }

    pub fn close_room(&mut self, room: &str) -> Vec<Closed<T>> {
        self.close_where(|e| (&*e.room == room).then_some(CloseReason::RoomClosed))
    }

    /// The control connection `conn` ended: all its sessions end.
    pub fn close_conn(&mut self, conn: u64) -> Vec<Closed<T>> {
        self.close_where(|e| (e.conn == conn).then_some(CloseReason::ControlClosed))
    }

    /// A new control connection `conn` took over: every session of other connections ends.
    pub fn close_other_conns(&mut self, conn: u64) -> Vec<Closed<T>> {
        self.close_where(|e| (e.conn != conn).then_some(CloseReason::ControlClosed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use CloseReason::*;

    const R1: &str = "00000000-0000-0000-0000-000000000001";
    const R2: &str = "00000000-0000-0000-0000-000000000002";
    const A: &str = "aaaaaaaa-0000-0000-0000-000000000000";
    const B: &str = "bbbbbbbb-0000-0000-0000-000000000000";
    const C: &str = "cccccccc-0000-0000-0000-000000000000";

    fn summary(closed: &[Closed<u32>]) -> Vec<(String, CloseReason, Option<u32>)> {
        closed
            .iter()
            .map(|c| (c.sid.to_string(), c.reason, c.value))
            .collect()
    }

    fn sids(r: &Registry<u32>) -> Vec<String> {
        r.iter().map(|e| e.sid.to_string()).collect()
    }

    #[test]
    fn join_replaces_same_room_and_peer_only() {
        let mut r = Registry::new(10, 10);
        assert!(r.join(1, "s1", R1, A, None, 1).1);
        assert!(r.join(1, "s2", R2, A, None, 2).1); // same peer, other room: independent
        assert!(r.join(1, "s3", R1, B, None, 3).1);
        let (closed, ok) = r.join(1, "s4", R1, A, None, 4);
        assert!(ok);
        assert_eq!(summary(&closed), vec![("s1".into(), Replaced, Some(1))]);
        assert_eq!(sids(&r), ["s2", "s3", "s4"]);
        // Sessions of one room share the room allocation.
        let rooms: Vec<_> = r
            .iter()
            .filter(|e| &*e.room == R1)
            .map(|e| e.room.clone())
            .collect();
        assert!(Arc::ptr_eq(&rooms[0], &rooms[1]));
    }

    #[test]
    fn duplicate_session_id_is_rejected_and_closed() {
        let mut r = Registry::new(10, 10);
        r.join(1, "s1", R1, A, None, 1);
        let (closed, ok) = r.join(1, "s1", R1, B, None, 2);
        assert!(!ok);
        assert_eq!(summary(&closed), vec![("s1".into(), Rejected, Some(1))]);
        assert_eq!(r.len(), 0);
    }

    #[test]
    fn kick_closes_only_that_peer_in_that_room() {
        let mut r = Registry::new(10, 10);
        r.join(1, "a1", R1, A, None, 1);
        r.join(1, "b1", R1, B, None, 2);
        r.join(1, "a2", R2, A, None, 3);
        assert_eq!(
            summary(&r.kick(R1, A)),
            vec![("a1".into(), Kicked, Some(1))]
        );
        assert_eq!(sids(&r), ["b1", "a2"]);
        assert!(r.kick(R1, C).is_empty());
        assert!(r.kick(R1, A).is_empty());
    }

    #[test]
    fn close_room_closes_every_session_of_the_room() {
        let mut r = Registry::new(10, 10);
        r.join(1, "a1", R1, A, None, 1);
        r.join(1, "b1", R1, B, None, 2);
        r.join(1, "a2", R2, A, None, 3);
        let closed = r.close_room(R1);
        assert_eq!(
            summary(&closed),
            vec![
                ("a1".into(), RoomClosed, Some(1)),
                ("b1".into(), RoomClosed, Some(2))
            ]
        );
        assert_eq!(sids(&r), ["a2"]);
    }

    #[test]
    fn room_full_uses_the_smaller_limit_and_keeps_replaced_session() {
        let mut r = Registry::new(100, 3);
        r.join(1, "a", R1, A, Some(2), 1);
        r.join(1, "b", R1, B, Some(2), 2);
        let (closed, ok) = r.join(1, "c", R1, C, Some(2), 3);
        assert!(!ok);
        assert_eq!(summary(&closed), vec![("c".into(), RoomFull, None)]);
        // Rejoin of a present peer replaces it even in a full room.
        let (closed, ok) = r.join(1, "a-new", R1, A, Some(2), 4);
        assert!(ok);
        assert_eq!(summary(&closed), vec![("a".into(), Replaced, Some(1))]);
        // A larger request is capped by --max-room-size (3).
        assert!(r.join(1, "c", R1, C, Some(50), 5).1);
        let d = "dddddddd-0000-0000-0000-000000000000";
        let (closed, ok) = r.join(1, "d", R1, d, Some(50), 6);
        assert!(!ok);
        assert_eq!(summary(&closed), vec![("d".into(), RoomFull, None)]);
        // Other rooms are unaffected.
        assert!(r.join(1, "x", R2, A, None, 7).1);
        // A lowered limit refuses a rejoin, and the old session stays.
        let (closed, ok) = r.join(1, "a-3", R1, A, Some(1), 8);
        assert!(!ok);
        assert_eq!(summary(&closed), vec![("a-3".into(), RoomFull, None)]);
        assert!(r.get("a-new").is_some());
    }

    #[test]
    fn server_full() {
        let mut r = Registry::new(2, 10);
        r.join(1, "a", R1, A, None, 1);
        r.join(1, "b", R2, B, None, 2);
        let (closed, ok) = r.join(1, "c", R1, C, None, 3);
        assert!(!ok);
        assert_eq!(summary(&closed), vec![("c".into(), ServerFull, None)]);
        // Replacing does not need a free slot.
        let (closed, ok) = r.join(1, "a2", R1, A, None, 4);
        assert!(ok);
        assert_eq!(summary(&closed), vec![("a".into(), Replaced, Some(1))]);
        assert_eq!(r.len(), 2);
    }

    #[test]
    fn control_connection_loss_closes_all_its_sessions() {
        let mut r = Registry::new(10, 10);
        r.join(1, "a", R1, A, None, 1);
        r.join(1, "b", R2, B, None, 2);
        // A new connection takes over: everything of connection 1 ends.
        r.join(2, "c", R1, C, None, 3);
        let closed = r.close_other_conns(2);
        assert_eq!(
            summary(&closed),
            vec![
                ("a".into(), ControlClosed, Some(1)),
                ("b".into(), ControlClosed, Some(2))
            ]
        );
        assert_eq!(sids(&r), ["c"]);
        let closed = r.close_conn(2);
        assert_eq!(summary(&closed), vec![("c".into(), ControlClosed, Some(3))]);
        assert_eq!(r.len(), 0);
    }
}
