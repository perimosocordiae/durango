use crate::agent::common::*;
use crate::cards::CardAction;
use crate::data::{BonusToken, Terrain};
use crate::game::{
    BuyCardAction, DrawAction, GameState, MoveAction, PlayerAction,
};
use rand::{Rng, RngCore};

#[derive(Default)]
pub(super) struct GreedyAgent {}
impl Agent for GreedyAgent {
    fn choose_action(
        &self,
        game: &GameState,
        rng: &mut dyn RngCore,
    ) -> PlayerAction {
        let me = game.curr_player();
        if game.map.is_finish(me.position) {
            return PlayerAction::FinishTurn;
        }
        let my_idx = game.map.node_idx(me.position).unwrap();

        // Check if we can enter a cave.
        for (dir, pos, node) in game.graph.neighbors_of_idx(&game.map, my_idx) {
            if node.terrain == Terrain::Cave && game.can_visit_cave(pos) {
                return PlayerAction::Move(MoveAction::cave(dir));
            }
        }

        // Play any draw cards / tokens.
        if let Some(act) = valid_draw_actions(game).into_iter().next() {
            return PlayerAction::Draw(act);
        }

        // Play any FreeBuy cards, picking the most expensive card possible.
        if me
            .hand
            .iter()
            .any(|c| matches!(c.action, Some(CardAction::FreeBuy)))
            && let Some(buy) = choose_most_expensive_buy(game, rng)
        {
            return PlayerAction::BuyCard(buy);
        }

        // Trash any starter cards, if we have trashes available, and if it's
        // not going to leave us with too few cards.
        let safe_trashes = safe_trash_indices(me);
        if !safe_trashes.is_empty() {
            let idxs = safe_trashes
                .into_iter()
                .filter(|&i| me.hand[i].movement.iter().sum::<u8>() == 1)
                .take(me.trashes)
                .collect::<Vec<_>>();
            if !idxs.is_empty() {
                return PlayerAction::Trash(idxs);
            }
        }

        // Try to move as close to the finish as possible.
        // TODO: score moves by some heuristic function instead of just distance
        // to the finish. Account for value of cards used, etc.
        let dists = &game.graph.dists;
        let best_move = all_move_candidates(game, false, false)
            .into_iter()
            .min_by_key(|cand| {
                dists[cand.node_idx] - (cand.num_barriers * 10) as i32
            });
        if let Some(cand) = &best_move
            && (dists[cand.node_idx] < dists[my_idx] || cand.num_barriers > 0)
        {
            return PlayerAction::Move(best_move.unwrap().action);
        }

        // Try to buy the most expensive card possible (including with Desert tokens).
        if let Some(buy) = choose_most_expensive_buy(game, rng) {
            return PlayerAction::BuyCard(buy);
        }

        if me.hand.is_empty() {
            return PlayerAction::FinishTurn;
        }

        // If we can replace our hand with new cards, do so.
        if let Some(idx) = me.token_index(BonusToken::ReplaceHand) {
            return PlayerAction::Draw(DrawAction {
                card: None,
                token: Some(idx),
            });
        }

        // We're stuck, so try a lateral move if possible.
        // TODO: if we're stuck for more than one turn, allow back-moves too.
        if let Some(cand) = best_move
            && dists[cand.node_idx] == dists[my_idx]
        {
            return PlayerAction::Move(cand.action);
        }

        // End turn, keeping up to 2 strong cards for next turn.
        end_of_turn_action(game, false)
    }
}

fn choose_most_expensive_buy(
    game: &GameState,
    rng: &mut dyn RngCore,
) -> Option<BuyCardAction> {
    let buys = valid_buy_actions(game);
    let max_cost = buys
        .iter()
        .map(|b| game.buyable_card(&b.index).cost)
        .max()?;
    let mut best_buys: Vec<BuyCardAction> = buys
        .into_iter()
        .filter(|b| game.buyable_card(&b.index).cost == max_cost)
        .collect();
    let idx = rng.random_range(0..best_buys.len());
    Some(best_buys.swap_remove(idx))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cards::Card;
    use crate::data::{AxialCoord, Barrier, HexDirection, HexMap};
    use crate::player::Player;

    #[test]
    fn test_greedy_prefers_discarding_explorer_over_native_on_swamp() {
        let rng = &mut rand::rng();
        let map = HexMap::from_test_nodes(
            &[(0, 0, Terrain::Jungle, 1, 0), (1, 0, Terrain::Swamp, 1, 1)],
            1,
        );
        let native = Card {
            movement: [0, 0, 0],
            single_use: false,
            action: Some(CardAction::FreeMove),
        };
        let mut p = Player::new(AxialCoord { q: 0, r: 0 }, rng);
        p.hand = vec![native, Card::explorer()];
        let game = GameState::from_parts(map, vec![p], 0);
        let cand = single_step_move_for_node(
            0,
            1,
            HexDirection::East,
            &game,
            0,
            false,
        )
        .unwrap();
        // Should discard Explorer (index 1), not Native (index 0).
        assert_eq!(cand.action.cards, vec![1]);
    }

    #[test]
    fn test_greedy_does_not_trash_below_four_cards_on_village() {
        let map = HexMap::from_test_nodes(
            &[
                (0, 0, Terrain::Jungle, 1, 0),
                (1, 0, Terrain::Village, 1, 1),
            ],
            1,
        );
        let mut p =
            Player::from_parts(AxialCoord { q: 0, r: 0 }, vec![], vec![]);
        p.hand = vec![
            Card::explorer(),
            Card::explorer(),
            Card::traveler(),
            Card::sailor(),
        ];
        let game = GameState::from_parts(map, vec![p], 0);
        assert!(
            single_step_move_for_node(
                0,
                1,
                HexDirection::East,
                &game,
                0,
                false,
            )
            .is_none()
        );
    }

    #[test]
    fn test_greedy_swamp_barrier_candidate_keeps_current_node_idx() {
        let rng = &mut rand::rng();
        let map = HexMap::from_test_nodes(
            &[
                (0, 0, Terrain::Jungle, 1, 0),
                (1, 0, Terrain::Invalid, 99, 1),
            ],
            2,
        );
        let mut p = Player::new(AxialCoord { q: 0, r: 0 }, rng);
        p.hand = vec![Card::explorer()];
        let mut game = GameState::from_parts(map, vec![p], 0);
        game.barriers.push(Barrier {
            from_board: 0,
            to_board: 1,
            terrain: Terrain::Swamp,
            cost: 1,
            edges: vec![],
        });
        let cand = single_step_move_for_node(
            0,
            1,
            HexDirection::East,
            &game,
            0,
            false,
        )
        .unwrap();
        // Breaking a barrier leaves the player at their current node (idx 0).
        assert_eq!(cand.node_idx, 0);
    }
}
