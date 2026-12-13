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
        let my_board_idx =
            game.map.node_at_idx(my_idx).unwrap().board_idx as usize;
        // Deduplicate identical cards in hand before running BFS.
        let mut uniq_hand: Vec<_> =
            me.hand.iter().enumerate().map(|(i, c)| (c, i)).collect();
        uniq_hand.sort_unstable();
        uniq_hand.dedup_by(|a, b| a.0 == b.0);
        // Start with multi-card moves (single-tile only).
        let moves = game
            .graph
            .neighbor_indices(my_idx)
            .filter_map(|(nbr_idx, dir)| {
                single_step_move_for_node(
                    my_idx,
                    nbr_idx,
                    dir,
                    game,
                    my_board_idx,
                    false,
                )
            })
            // Look at all one-card moves.
            .chain(
                uniq_hand
                    .into_iter()
                    .filter_map(|(_, i)| {
                        all_moves_for_item(MoveIndex::Card(i), game, my_idx)
                    })
                    .flatten(),
            )
            // Also consider any token-only moves.
            .chain(
                (0..me.tokens.len())
                    .filter_map(|i| {
                        all_moves_for_item(MoveIndex::Token(i), game, my_idx)
                    })
                    .flatten(),
            );
        // TODO: score moves by some heuristic function instead of just distance
        // to the finish. Account for value of cards used, etc.
        let dists = &game.graph.dists;
        let best_move = moves.min_by_key(|cand| {
            dists[cand.node_idx] - (cand.num_barriers * 10) as i32
        });
        if let Some(cand) = &best_move
            && (dists[cand.node_idx] < dists[my_idx] || cand.num_barriers > 0)
        {
            return PlayerAction::Move(best_move.unwrap().action);
        }

        // TODO: allow buying with token, even if we have no cards.
        if me.hand.is_empty() {
            return PlayerAction::FinishTurn;
        }

        // Try to buy the most expensive card possible.
        if let Some(buy) = choose_most_expensive_buy(game, rng) {
            return PlayerAction::BuyCard(buy);
        }

        // If we can replace our hand with new cards, do so.
        if let Some(idx) = me
            .tokens
            .iter()
            .position(|t| matches!(t, BonusToken::ReplaceHand))
        {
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

        // Nothing else to do, discard all cards.
        PlayerAction::Discard((0..me.hand.len()).collect())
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
    use crate::data::{AxialCoord, Barrier, HexDirection, HexMap, Node};
    use crate::player::Player;

    #[test]
    fn test_greedy_prefers_discarding_explorer_over_native_on_swamp() {
        let rng = &mut rand::rng();
        let j1 = serde_json::to_string(&Node {
            terrain: Terrain::Jungle,
            cost: 1,
            board_idx: 0,
        })
        .unwrap();
        let s1 = serde_json::to_string(&Node {
            terrain: Terrain::Swamp,
            cost: 1,
            board_idx: 1,
        })
        .unwrap();
        let map: HexMap = serde_json::from_str(&format!(
            r#"{{"qs":[0,1],"rs":[0,0],"nodes":[{j1},{s1}],"finish_idx":1}}"#
        ))
        .unwrap();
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
        let j1 = serde_json::to_string(&Node {
            terrain: Terrain::Jungle,
            cost: 1,
            board_idx: 0,
        })
        .unwrap();
        let v1 = serde_json::to_string(&Node {
            terrain: Terrain::Village,
            cost: 1,
            board_idx: 1,
        })
        .unwrap();
        let map: HexMap = serde_json::from_str(&format!(
            r#"{{"qs":[0,1],"rs":[0,0],"nodes":[{j1},{v1}],"finish_idx":1}}"#
        ))
        .unwrap();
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
        let j1 = serde_json::to_string(&Node {
            terrain: Terrain::Jungle,
            cost: 1,
            board_idx: 0,
        })
        .unwrap();
        let inv = serde_json::to_string(&Node {
            terrain: Terrain::Invalid,
            cost: 99,
            board_idx: 1,
        })
        .unwrap();
        let map: HexMap = serde_json::from_str(&format!(
            r#"{{"qs":[0,1],"rs":[0,0],"nodes":[{j1},{inv}],"finish_idx":2}}"#
        ))
        .unwrap();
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
