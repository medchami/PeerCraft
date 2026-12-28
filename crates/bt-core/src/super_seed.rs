//! BEP 16 Super-Seeding (Initial Seeding) pure-data state machine.
//!
//! When acting as the sole initial seeder of a torrent, a super-seeder hides its
//! full bitfield and reveals one rare piece at a time via `Have` to each peer.
//! A peer is only offered a subsequent piece once *another* peer announces `Have`
//! for the piece previously given to it (proving the peer re-shared it to the swarm),
//! with a stall timeout and single-peer fallback so the swarm never deadlocks.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;

use crate::Bitfield;

/// Time (ms) before an unconfirmed super-seed offer is considered stalled and
/// eligible for reassignment / fallback.
pub const SUPER_SEED_STALL_TIMEOUT_MS: u64 = 120_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ActiveOffer {
    piece: u32,
    offered_at_ms: u64,
}

/// Pure-data BEP 16 super-seeding coordinator for a single torrent.
#[derive(Debug, Clone)]
pub struct SuperSeeder {
    num_pieces: usize,
    /// Active unconfirmed piece offer per peer.
    peer_offers: HashMap<SocketAddr, ActiveOffer>,
    /// Reverse lookup: piece -> peer currently holding the active offer for that piece.
    piece_holders: HashMap<u32, SocketAddr>,
    /// All pieces already advertised via `Have` to each peer (used to avoid duplicate
    /// offers and to gate `Request`s strictly to advertised pieces).
    peer_advertised: HashMap<SocketAddr, HashSet<u32>>,
    /// Round-robin starting offset for tie-breaking among equally rare pieces.
    next_cursor: usize,
}

impl SuperSeeder {
    /// Creates a new `SuperSeeder` for a torrent with `num_pieces` pieces.
    pub fn new(num_pieces: usize) -> Self {
        Self {
            num_pieces,
            peer_offers: HashMap::new(),
            piece_holders: HashMap::new(),
            peer_advertised: HashMap::new(),
            next_cursor: 0,
        }
    }

    /// Resets all tracking state (e.g. when super-seeding is toggled off).
    pub fn clear(&mut self) {
        self.peer_offers.clear();
        self.piece_holders.clear();
        self.peer_advertised.clear();
        self.next_cursor = 0;
    }

    /// Offers the next rare piece to `peer`, returning `Some(piece_index)` if a new
    /// `Have` should be sent, or `None` if `peer` is still waiting for confirmation
    /// of its previous piece (or already has all pieces).
    pub fn offer_piece(
        &mut self,
        peer: SocketAddr,
        peer_bf: &Bitfield,
        availability: &[u32],
        now_ms: u64,
    ) -> Option<u32> {
        if self.num_pieces == 0 {
            return None;
        }

        // If this peer already has an active unconfirmed offer:
        // - If another peer hasn't confirmed it yet and it hasn't timed out, wait.
        // - Exception: if this is the ONLY tracked peer in the swarm and it already
        //   reported having the offered piece, allow progressing so a 1-leecher swarm
        //   never deadlocks waiting for a non-existent second peer.
        if let Some(offer) = self.peer_offers.get(&peer).copied() {
            let timed_out =
                now_ms.saturating_sub(offer.offered_at_ms) >= SUPER_SEED_STALL_TIMEOUT_MS;
            let solo_peer_completed =
                self.peer_advertised.len() <= 1 && peer_bf.has_piece(offer.piece as usize);
            if !timed_out && !solo_peer_completed {
                return None;
            }
            self.peer_offers.remove(&peer);
            if self.piece_holders.get(&offer.piece) == Some(&peer) {
                self.piece_holders.remove(&offer.piece);
            }
        }

        let advertised = self.peer_advertised.entry(peer).or_default();

        // Pick the rarest piece not already held by `peer` and not yet advertised to `peer`.
        // Prefer pieces not currently held by another active offer (`unassigned`).
        let mut best_unassigned: Option<(u32, usize)> = None;
        let mut best_any: Option<(u32, usize)> = None;

        for step in 0..self.num_pieces {
            let idx = (self.next_cursor + step) % self.num_pieces;
            let piece_u32 = idx as u32;
            if peer_bf.has_piece(idx) || advertised.contains(&piece_u32) {
                continue;
            }
            let avail = availability.get(idx).copied().unwrap_or(0);
            let is_assigned = self.piece_holders.contains_key(&piece_u32);
            if !is_assigned {
                if best_unassigned.is_none_or(|(best_a, _)| avail < best_a) {
                    best_unassigned = Some((avail, idx));
                    if avail == 0 {
                        break;
                    }
                }
            } else if best_any.is_none_or(|(best_a, _)| avail < best_a) {
                best_any = Some((avail, idx));
            }
        }

        let (_, chosen_idx) = best_unassigned.or(best_any)?;
        let chosen = chosen_idx as u32;
        self.next_cursor = (chosen_idx + 1) % self.num_pieces;

        advertised.insert(chosen);
        self.peer_offers.insert(
            peer,
            ActiveOffer {
                piece: chosen,
                offered_at_ms: now_ms,
            },
        );
        self.piece_holders.entry(chosen).or_insert(peer);
        Some(chosen)
    }

    /// Records that `reporter` announced `Have(piece)` (or included `piece` in its `Bitfield`).
    ///
    /// If a *different* peer `owner` was holding the active super-seed offer for `piece`,
    /// this proves `owner` shared `piece` to the swarm: `owner`'s offer is cleared and
    /// `Some(owner)` is returned so the engine can wake `owner` and offer it a new piece.
    pub fn on_remote_have(&mut self, reporter: SocketAddr, piece: u32) -> Option<SocketAddr> {
        let owner = self.piece_holders.get(&piece).copied()?;
        if owner == reporter {
            return None;
        }
        self.piece_holders.remove(&piece);
        if self
            .peer_offers
            .get(&owner)
            .is_some_and(|o| o.piece == piece)
        {
            self.peer_offers.remove(&owner);
            return Some(owner);
        }
        None
    }

    /// Cleans up state when `peer` disconnects, releasing any piece it was holding.
    pub fn on_peer_disconnected(&mut self, peer: SocketAddr) {
        if let Some(offer) = self.peer_offers.remove(&peer) {
            if self.piece_holders.get(&offer.piece) == Some(&peer) {
                self.piece_holders.remove(&offer.piece);
            }
        }
        self.peer_advertised.remove(&peer);
    }

    /// Returns `true` if `piece` has been advertised to `peer` during super-seeding.
    pub fn is_piece_allowed_for_peer(&self, peer: SocketAddr, piece: u32) -> bool {
        self.peer_advertised
            .get(&peer)
            .is_some_and(|set| set.contains(&piece))
    }

    /// Returns all piece indices in `our_bf` that have NOT yet been advertised to `peer`
    /// (used when super-seeding is toggled off so connected peers receive the rest of the torrent).
    pub fn unadvertised_pieces(&self, peer: SocketAddr, our_bf: &Bitfield) -> Vec<u32> {
        let advertised = self.peer_advertised.get(&peer);
        let mut missing = Vec::new();
        for idx in 0..self.num_pieces {
            let p = idx as u32;
            if our_bf.has_piece(idx) && !advertised.is_some_and(|set| set.contains(&p)) {
                missing.push(p);
            }
        }
        missing
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr};

    fn peer(port: u16) -> SocketAddr {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)
    }

    #[test]
    fn offers_distinct_rarest_pieces_and_unlocks_on_third_party_have() {
        let mut ss = SuperSeeder::new(4);
        let empty = Bitfield::new(4);
        let avail = vec![0u32; 4];
        let peer_a = peer(1001);
        let peer_b = peer(1002);

        // Peer A gets piece 0, Peer B gets piece 1 (distinct unassigned pieces).
        let p_a = ss.offer_piece(peer_a, &empty, &avail, 1000).unwrap();
        let p_b = ss.offer_piece(peer_b, &empty, &avail, 1000).unwrap();
        assert_eq!(p_a, 0);
        assert_eq!(p_b, 1);
        assert!(ss.is_piece_allowed_for_peer(peer_a, 0));
        assert!(!ss.is_piece_allowed_for_peer(peer_a, 1));

        // Peer A cannot get another piece before another peer confirms piece 0.
        assert_eq!(ss.offer_piece(peer_a, &empty, &avail, 2000), None);
        // Peer A reporting Have(0) itself does NOT unlock Peer A.
        assert_eq!(ss.on_remote_have(peer_a, 0), None);
        assert_eq!(ss.offer_piece(peer_a, &empty, &avail, 3000), None);

        // Peer B reports Have(0) -> proves Peer A shared it -> unlocks Peer A!
        assert_eq!(ss.on_remote_have(peer_b, 0), Some(peer_a));
        let p_a2 = ss.offer_piece(peer_a, &empty, &avail, 4000).unwrap();
        assert_eq!(p_a2, 2);
        assert!(ss.is_piece_allowed_for_peer(peer_a, 2));
    }

    #[test]
    fn disconnect_releases_piece_and_solo_peer_does_not_deadlock() {
        let mut ss = SuperSeeder::new(2);
        let mut bf = Bitfield::new(2);
        let avail = vec![0u32; 2];
        let peer_a = peer(2001);
        let peer_b = peer(2002);

        let p0 = ss.offer_piece(peer_a, &bf, &avail, 1000).unwrap();
        assert_eq!(p0, 0);

        // Solo peer finishes piece 0 -> allowed to advance without deadlocking.
        bf.set_piece(0);
        let p1 = ss.offer_piece(peer_a, &bf, &avail, 2000).unwrap();
        assert_eq!(p1, 1);

        // Disconnect Peer A -> Peer B can be offered piece 0.
        ss.on_peer_disconnected(peer_a);
        let empty = Bitfield::new(2);
        assert!(ss.offer_piece(peer_b, &empty, &avail, 3000).is_some());
    }

    #[test]
    fn stall_timeout_allows_new_offer_and_unadvertised_lists_remaining() {
        let mut ss = SuperSeeder::new(3);
        let empty = Bitfield::new(3);
        let avail = vec![0u32; 3];
        let peer_a = peer(3001);
        let peer_b = peer(3002);

        let p0 = ss.offer_piece(peer_a, &empty, &avail, 0).unwrap();
        let _ = ss.offer_piece(peer_b, &empty, &avail, 0).unwrap();
        assert_eq!(p0, 0);

        // Before timeout -> blocked.
        assert_eq!(
            ss.offer_piece(peer_a, &empty, &avail, SUPER_SEED_STALL_TIMEOUT_MS - 1),
            None
        );
        // At timeout -> allowed to offer next piece.
        let p2 = ss
            .offer_piece(peer_a, &empty, &avail, SUPER_SEED_STALL_TIMEOUT_MS)
            .unwrap();
        assert_eq!(p2, 2);

        let mut full = Bitfield::new(3);
        for i in 0..3 {
            full.set_piece(i);
        }
        assert_eq!(ss.unadvertised_pieces(peer_a, &full), vec![1]);
    }
}
