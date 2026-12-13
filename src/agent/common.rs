use crate::cards::{Card, CardAction};
use crate::data::{BonusToken, HexDirection, Terrain};
use crate::game::{
    BuyCardAction, DrawAction, GameState, MoveAction, PlayerAction,
};
use crate::player::Player;
use std::collections::VecDeque;

pub trait Agent {
    fn choose_action(
        &self,
        game: &GameState,
        rng: &mut dyn rand::RngCore,
    ) -> PlayerAction;
}

pub(super) fn can_safely_trash_card(
    card: &Card,
    sum_movement: [u8; 3],
) -> bool {
    (0..3).all(|t| sum_movement[t] > card.movement[t])
}

pub(super) fn safe_trash_indices(me: &Player) -> Vec<usize> {
    if me.trashes == 0 || me.num_cards() <= 4 {
        return Vec::new();
    }
    let sums = me.sum_movement();
    me.hand
        .iter()
        .enumerate()
        .filter_map(|(i, c)| can_safely_trash_card(c, sums).then_some(i))
        .collect()
}

pub(super) fn all_move_candidates(
    game: &GameState,
    include_caves: bool,
) -> Vec<MoveCandidate> {
    let me = game.curr_player();
    let my_idx = game.map.node_idx(me.position).unwrap();
    let mut candidates = Vec::new();

    // Get unique cards in hand to avoid duplicate move generation.
    let mut uniq_hand: Vec<(&Card, usize)> =
        me.hand.iter().enumerate().map(|(i, c)| (c, i)).collect();
    uniq_hand.sort_unstable();
    uniq_hand.dedup_by(|a, b| a.0 == b.0);
    for (_, i) in uniq_hand {
        add_moves_for_item(MoveIndex::Card(i), game, my_idx, &mut candidates);
    }

    // Also consider any token-only moves.
    for i in 0..me.tokens.len() {
        add_moves_for_item(MoveIndex::Token(i), game, my_idx, &mut candidates);
    }

    // Next, consider single-step moves (cave, swamp barrier, swamp, village).
    let from_board = game.map.node_at_idx(my_idx).unwrap().board_idx as usize;
    for (nbr_idx, dir) in game.graph.neighbor_indices(my_idx) {
        if let Some(cand) = single_step_move_for_node(
            my_idx,
            nbr_idx,
            dir,
            game,
            from_board,
            include_caves,
        ) {
            candidates.push(cand);
        }
    }
    candidates
}

pub(super) fn valid_move_actions(game: &GameState) -> Vec<MoveAction> {
    all_move_candidates(game, true)
        .into_iter()
        .map(|cand| cand.action)
        .collect()
}

/// Generate a single-step move for a cave, swamp barrier, swamp, or village
/// neighbor. Cards to discard/trash are chosen heuristically (lowest value
/// non-action cards for swamps; safe starter cards for villages).
pub(super) fn single_step_move_for_node(
    my_idx: usize,
    node_idx: usize,
    dir: HexDirection,
    game: &GameState,
    from_board: usize,
    include_caves: bool,
) -> Option<MoveCandidate> {
    let me = game.curr_player();
    let hand = &me.hand;
    let node = game.map.node_at_idx(node_idx)?;
    // Check if we're breaking a barrier first.
    if let Some(barrier_idx) =
        game.barrier_index(from_board, node.board_idx as usize)
    {
        let barrier = &game.barriers[barrier_idx];
        // Only consider swamp barriers; movement barriers are handled via BFS.
        if !matches!(barrier.terrain, Terrain::Swamp)
            || barrier.cost as usize > hand.len()
        {
            return None;
        }
        let cards = lowest_value_cards(hand, barrier.cost as usize);
        return Some(MoveCandidate {
            node_idx: my_idx,
            action: MoveAction::multi_card(cards, dir),
            num_barriers: 1,
        });
    }
    let pos = game.map.coord_at_idx(node_idx)?;
    if include_caves
        && matches!(node.terrain, Terrain::Cave)
        && game.can_visit_cave(pos)
    {
        return Some(MoveCandidate {
            node_idx: my_idx,
            action: MoveAction::cave(dir),
            num_barriers: 0,
        });
    }
    let cost = node.cost as usize;
    let card_indices: Vec<usize> = match node.terrain {
        Terrain::Swamp => {
            if hand.len() < cost {
                return None;
            }
            lowest_value_cards(hand, cost)
        }
        Terrain::Village => {
            if hand.len() < cost || me.num_cards() < 4 + cost {
                return None;
            }
            let sums = me.sum_movement();
            let idxs: Vec<usize> = hand
                .iter()
                .enumerate()
                .filter_map(|(i, card)| {
                    (card.movement.iter().sum::<u8>() == 1
                        && can_safely_trash_card(card, sums))
                    .then_some(i)
                })
                .take(cost)
                .collect();
            if idxs.len() < cost {
                return None;
            }
            idxs
        }
        _ => return None,
    };
    let mut action = MoveAction::multi_card(card_indices, dir);
    if game.is_occupied(pos) {
        let share_idx = me.token_index(BonusToken::ShareHex)?;
        action.tokens.push(share_idx);
    }
    Some(MoveCandidate {
        node_idx,
        action,
        num_barriers: 0,
    })
}

fn lowest_value_cards(hand: &[Card], count: usize) -> Vec<usize> {
    let mut idxs: Vec<usize> = (0..hand.len()).collect();
    idxs.sort_unstable_by_key(|&i| {
        let c = &hand[i];
        (c.action.is_some(), *c.movement.iter().max().unwrap())
    });
    idxs.truncate(count);
    idxs
}

pub(super) fn valid_buy_actions(game: &GameState) -> Vec<BuyCardAction> {
    let me = game.curr_player();
    let double_use: Vec<usize> =
        me.token_index(BonusToken::DoubleUse).into_iter().collect();

    // Check for FreeBuy cards first.
    if let Some(i) = me
        .hand
        .iter()
        .position(|c| matches!(c.action, Some(CardAction::FreeBuy)))
    {
        return game
            .buyable_cards(true)
            .map(|(index, _)| BuyCardAction {
                cards: vec![i],
                tokens: double_use.clone(),
                index,
            })
            .collect();
    }

    // Otherwise, buy cards normally.
    if !me.can_buy {
        return Vec::new();
    }
    let hand_size = me.hand.len();
    let cash: u8 = me.hand.iter().map(|c| c.gold_value()).sum();
    // Only use DoubleUse if paying with a single-use gold card.
    let tokens = if me.hand.iter().any(|c| c.single_use && c.gold_value() > 1) {
        double_use
    } else {
        Vec::new()
    };
    game.buyable_cards(game.has_open_shop())
        .filter(|(_, c)| c.cost <= cash)
        .map(|(index, _)| BuyCardAction {
            cards: (0..hand_size).collect(),
            tokens: tokens.clone(),
            index,
        })
        .collect()
}

pub(super) fn valid_draw_actions(game: &GameState) -> Vec<DrawAction> {
    let me = game.curr_player();
    let double_use = me.token_index(BonusToken::DoubleUse);
    me.hand
        .iter()
        .enumerate()
        .filter_map(|(i, c)| match c.action {
            Some(CardAction::Draw(_)) | Some(CardAction::DrawAndTrash(_)) => {
                Some(DrawAction {
                    card: Some(i),
                    token: if c.single_use { double_use } else { None },
                })
            }
            _ => None,
        })
        .chain(me.tokens.iter().enumerate().filter_map(|(i, t)| match t {
            BonusToken::DrawCard | BonusToken::TrashCard => Some(DrawAction {
                card: None,
                token: Some(i),
            }),
            _ => None,
        }))
        .collect()
}

pub(super) struct MoveCandidate {
    pub node_idx: usize,
    pub action: MoveAction,
    pub num_barriers: usize,
}

enum MoveIndex {
    Card(usize),
    Token(usize),
}

fn is_free_move(move_idx: &MoveIndex, me: &Player) -> bool {
    match *move_idx {
        MoveIndex::Card(card_idx) => {
            matches!(me.hand[card_idx].action, Some(CardAction::FreeMove))
        }
        MoveIndex::Token(token_idx) => {
            me.tokens[token_idx] == BonusToken::FreeMove
        }
    }
}

fn add_moves_for_item(
    move_idx: MoveIndex,
    game: &GameState,
    my_idx: usize,
    out: &mut Vec<MoveCandidate>,
) {
    let me = game.curr_player();
    if is_free_move(&move_idx, me) {
        add_free_moves(game, move_idx, my_idx, out);
        return;
    }
    let seen_moves = match move_idx {
        MoveIndex::Card(card_idx) => {
            let swap_symbol_idx = me.token_index(BonusToken::SwapSymbol);
            all_moves_helper(
                &me.hand[card_idx].movement,
                game,
                my_idx,
                swap_symbol_idx,
            )
        }
        MoveIndex::Token(token_idx) => {
            let Some((t, v)) = me.tokens[token_idx].movement() else {
                return;
            };
            let mut mv = [0u8; 3];
            mv[t] = v;
            all_moves_helper(&mv, game, my_idx, None)
        }
    };
    let double_use_idx = match move_idx {
        MoveIndex::Card(card_idx) if me.hand[card_idx].single_use => {
            me.token_index(BonusToken::DoubleUse)
        }
        _ => None,
    };
    out.extend(seen_moves.into_iter().map(|mut seen| {
        if let Some(i) = double_use_idx {
            seen.tokens.push(i);
        }
        let action = match move_idx {
            MoveIndex::Token(token_idx) => {
                seen.tokens.push(token_idx);
                MoveAction {
                    cards: Vec::new(),
                    tokens: seen.tokens,
                    path: seen.path,
                }
            }
            MoveIndex::Card(card_idx) => MoveAction {
                cards: vec![card_idx],
                tokens: seen.tokens,
                path: seen.path,
            },
        };
        MoveCandidate {
            node_idx: seen.node_idx,
            action,
            num_barriers: seen.num_barriers,
        }
    }));
}

fn add_free_moves(
    game: &GameState,
    move_idx: MoveIndex,
    my_idx: usize,
    out: &mut Vec<MoveCandidate>,
) {
    let curr_board_idx =
        game.map.node_at_idx(my_idx).unwrap().board_idx as usize;
    let share_hex_idx = game.curr_player().token_index(BonusToken::ShareHex);
    for (nbr_idx, dir) in game.graph.neighbor_indices(my_idx) {
        let Some(node) = game.map.node_at_idx(nbr_idx) else {
            continue;
        };
        if !node.is_passable() {
            continue;
        }
        // Free moves cannot be used to break barriers.
        if game
            .barrier_index(curr_board_idx, node.board_idx as usize)
            .is_some()
        {
            continue;
        }
        let mut action = match move_idx {
            MoveIndex::Token(token_idx) => {
                MoveAction::single_token(token_idx, vec![dir])
            }
            MoveIndex::Card(card_idx) => {
                MoveAction::single_card(card_idx, vec![dir])
            }
        };
        // Occupied hexes can only be moved into if we have a ShareHex token.
        let Some(pos) = game.map.coord_at_idx(nbr_idx) else {
            continue;
        };
        if game.is_occupied(pos) {
            let Some(share_idx) = share_hex_idx else {
                continue;
            };
            action.tokens.push(share_idx);
        }
        out.push(MoveCandidate {
            node_idx: nbr_idx,
            action,
            num_barriers: 0,
        });
    }
}

#[derive(Debug)]
struct SeenMove {
    node_idx: usize,
    path: Vec<HexDirection>,
    num_barriers: usize,
    tokens: Vec<usize>,
}

fn all_moves_helper(
    movement: &[u8; 3],
    game: &GameState,
    my_idx: usize,
    swap_symbol_idx: Option<usize>,
) -> Vec<SeenMove> {
    let max_move = *movement.iter().max().unwrap();
    if max_move == 0 {
        return Vec::new();
    }
    let share_hex_idx = game.curr_player().token_index(BonusToken::ShareHex);

    struct QueueElem {
        idx: usize,
        path: Vec<HexDirection>,
        terrain_idx: Option<usize>,
        cost: u8,
        barriers: Vec<usize>,
        used_swap: bool,
        used_share: bool,
    }

    let step_cost = |terrain: Terrain,
                     terrain_cost: u8,
                     elem: &QueueElem|
     -> Option<(usize, u8, bool)> {
        let t = terrain.move_index()?;
        if let Some(prev_t) = elem.terrain_idx
            && prev_t != t
        {
            return None;
        }
        let new_cost = elem.cost + terrain_cost;
        if new_cost > max_move {
            return None;
        }
        let needs_swap = elem.used_swap || new_cost > movement[t];
        if needs_swap && swap_symbol_idx.is_none() {
            return None;
        }
        Some((t, new_cost, needs_swap))
    };

    let build_tokens = |used_swap: bool, used_share: bool| {
        let mut tokens = Vec::new();
        if used_swap {
            tokens.push(swap_symbol_idx.unwrap());
        }
        if used_share {
            tokens.push(share_hex_idx.unwrap());
        }
        tokens
    };

    let mut queue = VecDeque::new();
    queue.push_back(QueueElem {
        idx: my_idx,
        path: Vec::new(),
        terrain_idx: None,
        cost: 0,
        barriers: Vec::new(),
        used_swap: false,
        used_share: false,
    });
    let mut seen: Vec<SeenMove> = Vec::new();
    // Track best cost to reach each hex, separately for (without ShareHex, with ShareHex).
    let mut best_cost = vec![[u8::MAX; 2]; game.map.num_nodes()];
    best_cost[my_idx] = [0, 0];
    // Track index in `seen` to replace suboptimal paths to the same hex.
    let mut seen_idx: Vec<Option<usize>> = vec![None; game.map.num_nodes()];

    while let Some(elem) = queue.pop_front() {
        if elem.cost >= max_move {
            continue;
        }
        let board_idx =
            game.map.node_at_idx(elem.idx).unwrap().board_idx as usize;
        let mut broken_here: Vec<usize> = Vec::new();
        for (nbr_idx, dir) in game.graph.neighbor_indices(elem.idx) {
            let node = game.map.node_at_idx(nbr_idx).unwrap();
            let nbr_board_idx = node.board_idx as usize;
            // Check if we're crossing a barrier for the first time.
            if let Some(barrier_idx) =
                game.barrier_index(board_idx, nbr_board_idx)
                && !elem.barriers.contains(&barrier_idx)
            {
                if broken_here.contains(&barrier_idx) {
                    continue;
                }
                let barrier = &game.barriers[barrier_idx];
                let Some((t, new_cost, used_swap)) =
                    step_cost(barrier.terrain, barrier.cost, &elem)
                else {
                    continue;
                };
                broken_here.push(barrier_idx);
                let mut new_path = elem.path.clone();
                new_path.push(dir);
                let mut new_barriers = elem.barriers.clone();
                new_barriers.push(barrier_idx);
                seen.push(SeenMove {
                    node_idx: elem.idx,
                    path: new_path.clone(),
                    num_barriers: new_barriers.len(),
                    tokens: build_tokens(used_swap, elem.used_share),
                });
                queue.push_back(QueueElem {
                    idx: elem.idx,
                    path: new_path,
                    terrain_idx: Some(t),
                    cost: new_cost,
                    barriers: new_barriers,
                    used_swap,
                    used_share: elem.used_share,
                });
            } else {
                let Some((t, new_cost, used_swap)) =
                    step_cost(node.terrain, node.cost, &elem)
                else {
                    continue;
                };
                let pos = game.map.coord_at_idx(nbr_idx).unwrap();
                let mut used_share = elem.used_share;
                if game.is_occupied(pos) {
                    if share_hex_idx.is_none() {
                        continue;
                    }
                    used_share = true;
                }
                let share_slot = usize::from(used_share);
                if new_cost >= best_cost[nbr_idx][share_slot] {
                    continue;
                }
                best_cost[nbr_idx][share_slot] = new_cost;
                if !used_share && new_cost < best_cost[nbr_idx][1] {
                    best_cost[nbr_idx][1] = new_cost;
                }
                let mut new_path = elem.path.clone();
                new_path.push(dir);
                let cand = SeenMove {
                    node_idx: nbr_idx,
                    path: new_path.clone(),
                    num_barriers: elem.barriers.len(),
                    tokens: build_tokens(used_swap, used_share),
                };
                if let Some(prev_i) = seen_idx[nbr_idx]
                    && seen[prev_i].num_barriers == cand.num_barriers
                {
                    seen[prev_i] = cand;
                } else {
                    seen_idx[nbr_idx] = Some(seen.len());
                    seen.push(cand);
                }
                queue.push_back(QueueElem {
                    idx: nbr_idx,
                    path: new_path,
                    terrain_idx: Some(t),
                    cost: new_cost,
                    barriers: elem.barriers.clone(),
                    used_swap,
                    used_share,
                });
            }
        }
    }
    seen
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{AxialCoord, Barrier, HexMap, LayoutInfo};
    use assert_matches::assert_matches;

    #[test]
    fn test_all_moves_helper() {
        // cargo run --example render_board -- -f svg --layout='B,0,0,0;Z,0,4,-4' | display
        let map = HexMap::create_custom(&[
            LayoutInfo::new('B', 0, 0, 0),
            LayoutInfo::new('Z', 0, 4, -4),
        ])
        .unwrap();
        // Bottom left hex of the map.
        let pos = AxialCoord { q: -3, r: 3 };
        let my_idx = map.node_idx(pos).unwrap();
        let players = vec![Player::new(pos, &mut rand::rng())];
        let game = GameState::from_parts(map, players, 0);

        // No movement => no moves.
        let seen = all_moves_helper(&[0, 0, 0], &game, my_idx, None);
        assert_eq!(seen.len(), 0);

        // 1 jungle move => 3 moves (NW, NE, E).
        let seen = all_moves_helper(&[1, 0, 0], &game, my_idx, None);
        assert_eq!(
            seen.len(),
            3,
            "Expected 3 moves, found {}:\n{seen:?}",
            seen.len()
        );
        assert_matches!(&seen[0], SeenMove { node_idx: _, path, num_barriers: 0, tokens: _ } if path.len() == 1);

        // 1 desert / water move => no moves.
        let seen = all_moves_helper(&[0, 1, 0], &game, my_idx, None);
        assert_eq!(seen.len(), 0);
        let seen = all_moves_helper(&[0, 0, 1], &game, my_idx, None);
        assert_eq!(seen.len(), 0);

        // 2 wildcard moves => 7 total moves.
        let seen = all_moves_helper(&[2, 2, 2], &game, my_idx, None);
        assert_eq!(
            seen.len(),
            7,
            "Expected 7 moves, found {}:\n{seen:?}",
            seen.len()
        );

        // 2 desert moves with SwapSymbol token => 7 moves.
        let seen = all_moves_helper(&[0, 2, 0], &game, my_idx, Some(0));
        assert_eq!(
            seen.len(),
            7,
            "Expected 7 moves, found {}:\n{seen:?}",
            seen.len()
        );
    }

    #[test]
    fn test_finds_path() {
        // Check that we can route around a high-cost node.
        // start -> A(4) -> B(1) = 4 cost
        // start -> C(1) -> D(1) -> E(1) -> B(1) = 4 cost
        //
        //  C D
        // S A E
        //  . B
        let map = HexMap::from_test_nodes(
            &[
                (0, 0, Terrain::Jungle, 1, 0),
                (1, -1, Terrain::Jungle, 1, 0),
                (1, 0, Terrain::Jungle, 4, 0),
                (1, 1, Terrain::Jungle, 1, 1),
                (2, -1, Terrain::Jungle, 1, 0),
                (2, 0, Terrain::Jungle, 1, 0),
            ],
            1,
        );
        let pos = AxialCoord { q: 0, r: 0 };
        let my_idx = map.node_idx(pos).unwrap();
        assert_eq!(my_idx, 0);
        let players = vec![Player::new(pos, &mut rand::rng())];
        let game = GameState::from_parts(map, players, 0);

        let seen = all_moves_helper(&[4, 0, 0], &game, my_idx, None);
        assert_eq!(
            seen.len(),
            5,
            "Expected 5 moves, found {}:\n{seen:?}",
            seen.len()
        );
    }

    #[test]
    fn test_breaks_barrier() {
        // start -> A(1) -> barrier(2) -> B(1) = 4 cost
        // S A | B
        let map = HexMap::from_test_nodes(
            &[
                (0, 0, Terrain::Jungle, 1, 0),
                (1, 0, Terrain::Jungle, 1, 0),
                (2, 0, Terrain::Jungle, 1, 1),
            ],
            2,
        );
        let pos = AxialCoord { q: 0, r: 0 };
        let my_idx = map.node_idx(pos).unwrap();
        assert_eq!(my_idx, 0);
        let players = vec![Player::new(pos, &mut rand::rng())];
        let mut game = GameState::from_parts(map, players, 0);
        game.barriers.push(Barrier {
            from_board: 0,
            to_board: 1,
            terrain: Terrain::Jungle,
            cost: 2,
            edges: vec![],
        });

        let seen = all_moves_helper(&[4, 0, 0], &game, my_idx, None);
        assert_eq!(
            seen.len(),
            3,
            "Expected 3 moves, found {}:\n{seen:?}",
            seen.len()
        );
        assert_eq!(seen[0].num_barriers, 0);
        assert_eq!(seen[1].num_barriers, 1);
        assert_eq!(seen[2].num_barriers, 1);
    }

    #[test]
    fn test_finds_cheaper_path_to_continue() {
        // S(0,0) -> A(1,0, J3) -> B(2,0, J1) costs 4 (2 steps, cannot reach F(2))
        // S(0,0) -> C(0,1, J1) -> D(1,1, J1) -> B(2,0, J1) -> F(3,0, J2) costs 5!
        let map = HexMap::from_test_nodes(
            &[
                (0, 0, Terrain::Jungle, 1, 0),
                (0, 1, Terrain::Jungle, 1, 0),
                (1, 0, Terrain::Jungle, 3, 0),
                (1, 1, Terrain::Jungle, 1, 0),
                (2, 0, Terrain::Jungle, 1, 0),
                (3, 0, Terrain::Jungle, 2, 1),
            ],
            1,
        );
        let pos = AxialCoord { q: 0, r: 0 };
        let my_idx = map.node_idx(pos).unwrap();
        let f_idx = map.node_idx(AxialCoord { q: 3, r: 0 }).unwrap();
        let players = vec![Player::new(pos, &mut rand::rng())];
        let game = GameState::from_parts(map, players, 0);

        let seen = all_moves_helper(&[5, 0, 0], &game, my_idx, None);
        assert!(
            seen.iter().any(|m| m.node_idx == f_idx),
            "Expected to reach F(3,0) via cheaper path, seen={seen:?}"
        );
    }

    #[test]
    fn test_can_safely_trash_starter_deck() {
        let mut p = Player::new(AxialCoord { q: 0, r: 0 }, &mut rand::rng());
        p.trashes = 1;
        // Starter deck has 3 Explorers, 4 Travelers, 1 Sailor (total 8 cards).
        // Trashing an Explorer or Traveler should be allowed!
        assert!(!safe_trash_indices(&p).is_empty());
    }
}
