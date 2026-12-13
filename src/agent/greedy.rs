use crate::agent::common::*;
use crate::cards::{Card, CardAction};
use crate::data::{BonusToken, HexDirection, Terrain};
use crate::game::{
    BuyCardAction, BuyIndex, DrawAction, GameState, MoveAction, PlayerAction,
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
        {
            let buys = valid_buy_actions(game);
            if let Some(max_cost) =
                buys.iter().map(|b| game.buyable_card(&b.index).cost).max()
            {
                let mut best_buys: Vec<BuyCardAction> = buys
                    .into_iter()
                    .filter(|b| game.buyable_card(&b.index).cost == max_cost)
                    .collect();
                let idx = rng.random_range(0..best_buys.len());
                return PlayerAction::BuyCard(best_buys.swap_remove(idx));
            }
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
        // Start with multi-card moves (single-tile only).
        let moves = game
            .graph
            .neighbor_indices(my_idx)
            .filter_map(|(nbr_idx, dir)| {
                best_move_for_node(
                    my_idx,
                    nbr_idx,
                    dir,
                    game,
                    &me.hand,
                    my_board_idx,
                )
            })
            // Look at all one-card moves.
            .chain(
                (0..me.hand.len())
                    .filter_map(|i| {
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
        let hand_len = me.hand.len();
        let cash = me.hand.iter().map(|c| c.gold_value()).sum();
        if me.can_buy
            && let Some(max_cost) = game
                .all_buyable_cards()
                .filter(|c| c.cost <= cash)
                .map(|c| c.cost)
                .max()
        {
            let double_use =
                if me.hand.iter().any(|c| c.single_use && c.gold_value() > 1) {
                    me.tokens
                        .iter()
                        .position(|t| matches!(t, BonusToken::DoubleUse))
                        .map(|i| vec![i])
                        .unwrap_or_else(Vec::new)
                } else {
                    vec![]
                };
            let mut buys: Vec<BuyCardAction> = game
                .shop
                .iter()
                .enumerate()
                .filter(|(_, c)| c.cost == max_cost)
                .map(|(i, _)| BuyCardAction {
                    cards: (0..hand_len).collect(),
                    tokens: double_use.clone(),
                    index: BuyIndex::Shop(i),
                })
                .collect();
            if game.has_open_shop() {
                buys.extend(
                    game.storage
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| c.cost == max_cost)
                        .map(|(i, _)| BuyCardAction {
                            cards: (0..hand_len).collect(),
                            tokens: double_use.clone(),
                            index: BuyIndex::Storage(i),
                        }),
                );
            }
            let idx = rng.random_range(0..buys.len());
            return PlayerAction::BuyCard(buys.swap_remove(idx));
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
        PlayerAction::Discard((0..hand_len).collect())
    }
}

fn best_move_for_node(
    my_idx: usize,
    node_idx: usize,
    dir: HexDirection,
    game: &GameState,
    hand: &[Card],
    board_idx: usize,
) -> Option<MoveCandidate> {
    let node = game.map.node_at_idx(node_idx).unwrap();
    // Check if we're breaking a barrier first.
    if let Some(barrier_idx) =
        game.barrier_index(board_idx, node.board_idx as usize)
    {
        let barrier = &game.barriers[barrier_idx];
        // Only consider swamp barriers, as the other types are handled via
        // regular card moves.
        if !matches!(barrier.terrain, Terrain::Swamp) {
            return None;
        }
        if barrier.cost > hand.len() as u8 {
            return None;
        }
        // Pick card indices to discard, ordered by value (keep action cards).
        let mut to_discard = hand.iter().enumerate().collect::<Vec<_>>();
        to_discard.sort_unstable_by_key(|(_, card)| {
            (card.action.is_some(), *card.movement.iter().max().unwrap())
        });
        to_discard.truncate(barrier.cost as usize);
        return Some(MoveCandidate {
            node_idx: my_idx,
            action: MoveAction::multi_card(
                to_discard.into_iter().map(|(i, _)| i).collect(),
                dir,
            ),
            num_barriers: 1,
        });
    }
    let mut card_indices: Vec<usize> = match node.terrain {
        Terrain::Swamp => {
            // Pick card indices to discard, ordered by value (keep action cards).
            let mut tmp = hand.iter().enumerate().collect::<Vec<_>>();
            tmp.sort_unstable_by_key(|(_, card)| {
                (card.action.is_some(), *card.movement.iter().max().unwrap())
            });
            tmp.into_iter().map(|(i, _)| i).collect()
        }
        Terrain::Village => {
            // Pick card indices to trash, only considering basic movement cards
            // and never dropping below 4 total cards.
            let me = game.curr_player();
            if me.num_cards() < 4 + node.cost as usize {
                return None;
            }
            let sums = me.sum_movement();
            hand.iter()
                .enumerate()
                .filter_map(|(i, card)| {
                    if card.movement.iter().sum::<u8>() == 1
                        && can_safely_trash_card(card, sums)
                    {
                        Some(i)
                    } else {
                        None
                    }
                })
                .collect()
        }
        _ => {
            return None;
        }
    };
    if card_indices.len() < node.cost.into() {
        return None;
    }
    card_indices.truncate(node.cost.into());
    let mut action = MoveAction::multi_card(card_indices, dir);

    // Check if the destination is occupied.
    let pos = game.map.coord_at_idx(node_idx).unwrap();
    if game.is_occupied(pos) {
        let share_idx = game
            .curr_player()
            .tokens
            .iter()
            .position(|t| matches!(t, BonusToken::ShareHex))?;
        action.tokens.push(share_idx);
    }
    Some(MoveCandidate {
        node_idx,
        action,
        num_barriers: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{AxialCoord, HexMap, Node};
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
        let hand = vec![native, Card::explorer()];
        let p = Player::new(AxialCoord { q: 0, r: 0 }, rng);
        let game = GameState::from_parts(map, vec![p], 0);
        let cand =
            best_move_for_node(0, 1, HexDirection::East, &game, &hand, 0)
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
            best_move_for_node(
                0,
                1,
                HexDirection::East,
                &game,
                &game.curr_player().hand,
                0,
            )
            .is_none()
        );
    }

    #[test]
    fn test_greedy_swamp_barrier_candidate_keeps_current_node_idx() {
        use crate::data::Barrier;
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
        let cand = best_move_for_node(
            0,
            1,
            HexDirection::East,
            &game,
            &game.curr_player().hand,
            0,
        )
        .unwrap();
        // Breaking a barrier leaves the player at their current node (idx 0).
        assert_eq!(cand.node_idx, 0);
    }
}
