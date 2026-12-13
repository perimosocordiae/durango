use crate::cards::Card;
use crate::data::{AxialCoord, BonusToken, BrokenBarrier};
use rand::prelude::SliceRandom;

const HAND_SIZE: usize = 4;

#[derive(Clone)]
pub struct Player {
    pub position: AxialCoord,
    deck: Vec<Card>,
    pub hand: Vec<Card>,
    pub(crate) played: Vec<Card>,
    pub(crate) discard: Vec<Card>,
    pub tokens: Vec<BonusToken>,
    pub trashes: usize,
    pub can_buy: bool,
    // Cave positions added when visited, removed when the player moves away.
    pub visited_caves: Vec<AxialCoord>,
    // Barriers broken, used for tie-breaking.
    pub broken_barriers: Vec<BrokenBarrier>,
}

fn remove_indices<T>(
    vec: &mut Vec<T>,
    indices: &[usize],
    mut on_removed: impl FnMut(T),
) {
    match indices {
        [] => {}
        &[i] => on_removed(vec.swap_remove(i)),
        _ => {
            for i in rev_sorted(indices) {
                on_removed(vec.swap_remove(i));
            }
        }
    }
}

fn rev_sorted(xs: &[usize]) -> Vec<usize> {
    let mut result = xs.to_vec();
    result.sort_unstable_by(|a, b| b.cmp(a));
    result
}

impl Player {
    pub(crate) fn new(
        position: AxialCoord,
        rng: &mut dyn rand::RngCore,
    ) -> Self {
        let mut deck = vec![
            Card::explorer(),
            Card::explorer(),
            Card::explorer(),
            Card::traveler(),
            Card::traveler(),
            Card::traveler(),
            Card::traveler(),
            Card::sailor(),
        ];
        deck.shuffle(rng);
        let hand = deck.split_off(HAND_SIZE);
        Self {
            position,
            deck,
            hand,
            played: Vec::new(),
            discard: Vec::new(),
            tokens: Vec::new(),
            trashes: 0,
            can_buy: true,
            visited_caves: Vec::new(),
            broken_barriers: Vec::new(),
        }
    }
    pub(crate) fn from_parts(
        position: AxialCoord,
        tokens: Vec<BonusToken>,
        broken_barriers: Vec<BrokenBarrier>,
    ) -> Self {
        Self {
            position,
            deck: Vec::new(),
            hand: Vec::new(),
            played: Vec::new(),
            discard: Vec::new(),
            tokens,
            trashes: 0,
            can_buy: false,
            visited_caves: Vec::new(),
            broken_barriers,
        }
    }
    /// Move specified `cards` from self.hand into self.played.
    pub(crate) fn mark_played(&mut self, cards: &[usize]) {
        remove_indices(&mut self.hand, cards, |c| self.played.push(c));
    }
    /// Move specified `cards` from self.hand directly into self.discard.
    pub(crate) fn discard_cards(&mut self, cards: &[usize]) {
        remove_indices(&mut self.hand, cards, |c| self.discard.push(c));
    }
    /// Remove specified `cards` from self.hand permanently.
    pub(crate) fn trash_cards(&mut self, cards: &[usize]) {
        remove_indices(&mut self.hand, cards, |_| {});
    }
    /// Remove specified `tokens` from self.tokens permanently.
    pub(crate) fn trash_tokens(&mut self, tokens: &[usize]) {
        remove_indices(&mut self.tokens, tokens, |_| {});
    }
    /// Fill hand from the deck, adding shuffled cards from the discard if needed.
    pub(crate) fn fill_hand(
        &mut self,
        hand_size: usize,
        rng: &mut dyn rand::RngCore,
    ) {
        while self.hand.len() < hand_size {
            if self.deck.is_empty() && !self.discard.is_empty() {
                // Shuffle the discard pile into the deck.
                self.deck.append(&mut self.discard);
                self.deck.shuffle(rng);
            }
            if let Some(card) = self.deck.pop() {
                self.hand.push(card);
            } else {
                break;
            }
        }
    }
    /// Set aside current hand into played, and draw a new hand.
    pub(crate) fn replace_hand(&mut self, rng: &mut dyn rand::RngCore) {
        let num_current = self.hand.len();
        self.played.append(&mut self.hand);
        self.fill_hand(num_current, rng);
    }
    /// Clean up after the turn is over.
    pub(crate) fn finish_turn(&mut self, rng: &mut dyn rand::RngCore) {
        // Discard all played cards.
        self.discard.append(&mut self.played);
        // Refill the hand for the next turn.
        self.fill_hand(HAND_SIZE, rng);
        // Reset per-turn state.
        self.trashes = 0;
        self.can_buy = true;
    }

    /// Total cards belonging to the player.
    pub fn num_cards(&self) -> usize {
        self.hand.len()
            + self.deck.len()
            + self.played.len()
            + self.discard.len()
    }

    pub(crate) fn token_index(&self, token: BonusToken) -> Option<usize> {
        self.tokens.iter().position(|&t| t == token)
    }

    pub fn deck_size(&self) -> usize {
        self.deck.len()
    }

    pub(crate) fn cards_iter(&self) -> impl Iterator<Item = &Card> {
        self.hand
            .iter()
            .chain(self.played.iter())
            .chain(self.deck.iter())
            .chain(self.discard.iter())
    }

    /// Total movement points across all cards.
    pub fn sum_movement(&self) -> [u8; 3] {
        let mut sums = [0u8; 3];
        for card in self.cards_iter() {
            for (i, &mv) in card.movement.iter().enumerate() {
                sums[i] += mv;
            }
        }
        sums
    }

    // All unique cards belonging to the player, along with their counts.
    pub fn all_cards(&self) -> Vec<(&Card, usize)> {
        let mut cards = self.cards_iter().collect::<Vec<_>>();
        cards.sort_unstable();
        if cards.len() < 2 {
            return cards.into_iter().map(|c| (c, 1)).collect();
        }
        let mut prev_card = cards[0];
        let mut count = 1;
        let mut result = Vec::new();
        for &card in &cards[1..] {
            if card == prev_card {
                count += 1;
            } else {
                result.push((prev_card, count));
                prev_card = card;
                count = 1;
            }
        }
        result.push((prev_card, count));
        result
    }

    pub fn debug_str(&self, idx: usize) -> String {
        format!(
            "P{idx}{:?}: hand={:?}, deck={}, played={}, discard={}, can_buy={}",
            self.position,
            self.hand,
            self.deck.len(),
            self.played.len(),
            self.discard.len(),
            self.can_buy
        )
    }
}

//////////////////////////
// Tests                //
//////////////////////////

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initialization() {
        let p = Player::new(AxialCoord { q: 3, r: -2 }, &mut rand::rng());
        assert_eq!(p.position, AxialCoord { q: 3, r: -2 });
        assert_eq!(p.hand.len(), HAND_SIZE);
        assert_eq!(p.deck.len(), 4);
        assert_eq!(p.played.len(), 0);
        assert_eq!(p.discard.len(), 0);
        assert_eq!(p.trashes, 0);
        assert!(p.can_buy);
        assert_eq!(p.visited_caves.len(), 0);
        assert_eq!(p.num_cards(), 8);
    }
}
