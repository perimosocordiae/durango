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
    all_card_combos: bool,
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
        if all_card_combos {
            add_single_step_moves_for_node(
                my_idx,
                nbr_idx,
                dir,
                game,
                from_board,
                include_caves,
                &mut candidates,
            );
        } else if let Some(cand) = single_step_move_for_node(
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
    all_move_candidates(game, true, false)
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

/// Generate all unique card-index combinations of length `cost` (for cost 1-2)
/// for Swamp/Village/Swamp-barrier single-step moves, falling back to the
/// single heuristic choice for cost >= 3.
fn add_single_step_moves_for_node(
    my_idx: usize,
    node_idx: usize,
    dir: HexDirection,
    game: &GameState,
    from_board: usize,
    include_caves: bool,
    out: &mut Vec<MoveCandidate>,
) {
    let me = game.curr_player();
    let hand = &me.hand;
    let Some(node) = game.map.node_at_idx(node_idx) else {
        return;
    };
    if let Some(barrier_idx) =
        game.barrier_index(from_board, node.board_idx as usize)
    {
        let barrier = &game.barriers[barrier_idx];
        let cost = barrier.cost as usize;
        if !matches!(barrier.terrain, Terrain::Swamp) || cost > hand.len() {
            return;
        }
        for cards in unique_card_combos(hand, cost, None) {
            out.push(MoveCandidate {
                node_idx: my_idx,
                action: MoveAction::multi_card(cards, dir),
                num_barriers: 1,
            });
        }
        return;
    }
    let Some(pos) = game.map.coord_at_idx(node_idx) else {
        return;
    };
    if include_caves
        && matches!(node.terrain, Terrain::Cave)
        && game.can_visit_cave(pos)
    {
        out.push(MoveCandidate {
            node_idx: my_idx,
            action: MoveAction::cave(dir),
            num_barriers: 0,
        });
        return;
    }
    let cost = node.cost as usize;
    let combos = match node.terrain {
        Terrain::Swamp => {
            if hand.len() < cost {
                return;
            }
            unique_card_combos(hand, cost, None)
        }
        Terrain::Village => {
            if hand.len() < cost || me.num_cards() < 4 + cost {
                return;
            }
            unique_card_combos(hand, cost, Some(me.sum_movement()))
        }
        _ => return,
    };
    let share_idx = if game.is_occupied(pos) {
        let Some(idx) = me.token_index(BonusToken::ShareHex) else {
            return;
        };
        Some(idx)
    } else {
        None
    };
    for cards in combos {
        let mut action = MoveAction::multi_card(cards, dir);
        if let Some(idx) = share_idx {
            action.tokens.push(idx);
        }
        out.push(MoveCandidate {
            node_idx,
            action,
            num_barriers: 0,
        });
    }
}

/// Generate unique card combinations of length `cost`. When `village_sums` is
/// `Some(sums)`, restricts to starter cards whose combined removal keeps all
/// movement sums > 0.
fn unique_card_combos(
    hand: &[Card],
    cost: usize,
    village_sums: Option<[u8; 3]>,
) -> Vec<Vec<usize>> {
    let eligible: Vec<usize> = match village_sums {
        None => (0..hand.len()).collect(),
        Some(sums) => hand
            .iter()
            .enumerate()
            .filter_map(|(i, c)| {
                (c.movement.iter().sum::<u8>() == 1
                    && can_safely_trash_card(c, sums))
                .then_some(i)
            })
            .collect(),
    };
    if eligible.len() < cost {
        return Vec::new();
    }
    match cost {
        1 => {
            let mut seen: Vec<Card> = Vec::new();
            let mut out = Vec::new();
            for i in eligible {
                if !seen.contains(&hand[i]) {
                    seen.push(hand[i]);
                    out.push(vec![i]);
                }
            }
            out
        }
        2 => {
            let mut seen: Vec<(Card, Card)> = Vec::new();
            let mut out = Vec::new();
            for (pos, &i) in eligible.iter().enumerate() {
                for &j in &eligible[pos + 1..] {
                    if let Some(sums) = village_sums {
                        let safe = (0..3).all(|t| {
                            sums[t] > hand[i].movement[t] + hand[j].movement[t]
                        });
                        if !safe {
                            continue;
                        }
                    }
                    let pair = if hand[i] <= hand[j] {
                        (hand[i], hand[j])
                    } else {
                        (hand[j], hand[i])
                    };
                    if !seen.contains(&pair) {
                        seen.push(pair);
                        out.push(vec![i, j]);
                    }
                }
            }
            out
        }
        _ => {
            if let Some(sums) = village_sums {
                let mut rem = sums;
                let mut chosen = Vec::new();
                for i in eligible {
                    if can_safely_trash_card(&hand[i], rem) {
                        for t in 0..3 {
                            rem[t] -= hand[i].movement[t];
                        }
                        chosen.push(i);
                        if chosen.len() == cost {
                            return vec![chosen];
                        }
                    }
                }
                Vec::new()
            } else {
                vec![lowest_value_cards(hand, cost)]
            }
        }
    }
}

/// Which movement terrains `[Jungle, Desert, Water]` still appear on boards at
/// or ahead of the current player (including unbroken barriers).
pub(super) fn remaining_terrains(game: &GameState) -> [bool; 3] {
    let my_board = game
        .map
        .node_at(game.curr_player().position)
        .map_or(0, |n| n.board_idx);
    let mut present = [false; 3];
    for (_, node) in game.map.all_nodes() {
        if node.board_idx >= my_board
            && let Some(t) = node.terrain.move_index()
        {
            present[t] = true;
        }
    }
    for bar in &game.barriers {
        if bar.to_board > my_board as usize
            && let Some(t) = bar.terrain.move_index()
        {
            present[t] = true;
        }
    }
    present
}

/// Closest opponent's hex distance to the finish (`i32::MAX` if no opponents).
pub(super) fn min_opponent_dist(game: &GameState) -> i32 {
    game.players
        .iter()
        .enumerate()
        .filter(|&(i, _)| i != game.curr_player_idx)
        .filter_map(|(_, p)| {
            game.map
                .node_idx(p.position)
                .map(|idx| game.graph.dists[idx])
        })
        .min()
        .unwrap_or(i32::MAX)
}

pub(super) fn end_of_turn_action(
    game: &GameState,
    hold_early_gold: bool,
) -> PlayerAction {
    let me = game.curr_player();
    if me.hand.is_empty() || game.map.is_finish(me.position) {
        return PlayerAction::FinishTurn;
    }
    let my_idx = game.map.node_idx(me.position).unwrap();
    let near_finish =
        game.graph.dists[my_idx] <= 3 || min_opponent_dist(game) <= 3;
    let terrains = remaining_terrains(game);
    let save_gold = hold_early_gold && !near_finish && game.round_idx < 5;

    // Keep up to 2 strong, still-relevant cards for next turn, always drawing
    // at least 2 fresh cards to avoid deadlocking on an unplayable hand.
    const MAX_KEEP: usize = 2;
    let useful_max_mv = |c: &Card| -> u8 {
        (0..3)
            .filter(|&t| terrains[t])
            .map(|t| c.movement[t])
            .max()
            .unwrap_or(0)
    };
    let mut keep_idxs: Vec<usize> = me
        .hand
        .iter()
        .enumerate()
        .filter_map(|(i, c)| {
            let useful = c.action.is_some()
                || useful_max_mv(c) >= 2
                || (!near_finish && c.gold_value() >= 4)
                || (save_gold && c.gold_value() >= 2);
            useful.then_some(i)
        })
        .collect();
    if keep_idxs.len() > MAX_KEEP {
        // Keep the highest-value cards.
        keep_idxs.sort_unstable_by(|&a, &b| {
            let ca = &me.hand[a];
            let cb = &me.hand[b];
            let ka = (
                save_gold && ca.gold_value() >= 2,
                ca.action.is_some(),
                useful_max_mv(ca),
                ca.gold_value(),
                ca.movement.iter().sum::<u8>(),
            );
            let kb = (
                save_gold && cb.gold_value() >= 2,
                cb.action.is_some(),
                useful_max_mv(cb),
                cb.gold_value(),
                cb.movement.iter().sum::<u8>(),
            );
            kb.cmp(&ka)
        });
        keep_idxs.truncate(MAX_KEEP);
    }
    let to_discard: Vec<usize> = (0..me.hand.len())
        .filter(|i| !keep_idxs.contains(i))
        .collect();
    if to_discard.is_empty() {
        PlayerAction::FinishTurn
    } else {
        PlayerAction::Discard(to_discard)
    }
}

pub(super) fn valid_buy_actions(game: &GameState) -> Vec<BuyCardAction> {
    let me = game.curr_player();
    let double_use_idx = me.token_index(BonusToken::DoubleUse);

    // Check for FreeBuy cards first.
    if let Some(i) = me
        .hand
        .iter()
        .position(|c| matches!(c.action, Some(CardAction::FreeBuy)))
    {
        let tokens: Vec<usize> = double_use_idx.into_iter().collect();
        return game
            .buyable_cards(true)
            .map(|(index, _)| BuyCardAction {
                cards: vec![i],
                tokens: tokens.clone(),
                index,
            })
            .collect();
    }

    // Otherwise, buy cards normally using a minimal-cost subset of hand cards
    // and Desert bonus tokens.
    if !me.can_buy {
        return Vec::new();
    }
    let desert_tokens: Vec<(usize, u8)> = me
        .tokens
        .iter()
        .enumerate()
        .filter_map(|(i, t)| match *t {
            BonusToken::Desert(v) => Some((i, v * 2)),
            _ => None,
        })
        .collect();
    let max_cash: u8 = me
        .hand
        .iter()
        .map(|c| c.gold_value())
        .chain(desert_tokens.iter().map(|&(_, g)| g))
        .sum();
    game.buyable_cards(game.has_open_shop())
        .filter(|(_, c)| c.cost <= max_cash)
        .filter_map(|(index, c)| {
            let (cards, tokens) = best_buy_payment(
                &me.hand,
                &desert_tokens,
                double_use_idx,
                c.cost,
            )?;
            Some(BuyCardAction {
                cards,
                tokens,
                index,
            })
        })
        .collect()
}

/// Find a minimal-opportunity-cost payment (hand card indices, token indices)
/// totaling at least `cost` half-gold.
fn best_buy_payment(
    hand: &[Card],
    desert_tokens: &[(usize, u8)],
    double_use_idx: Option<usize>,
    cost: u8,
) -> Option<(Vec<usize>, Vec<usize>)> {
    #[derive(Clone, Copy)]
    struct PayItem {
        is_card: bool,
        idx: usize,
        gold: u8,
        single_use_gold: bool,
        opp_cost: u16,
    }

    let mut items: Vec<PayItem> =
        Vec::with_capacity(hand.len() + desert_tokens.len());
    for (i, c) in hand.iter().enumerate() {
        let gold = c.gold_value();
        let opp_cost = (c.movement[0] + c.movement[2]) as u16
            + if c.action.is_some() { 6 } else { 0 };
        items.push(PayItem {
            is_card: true,
            idx: i,
            gold,
            single_use_gold: c.single_use && gold > 1,
            opp_cost,
        });
    }
    for &(tok_idx, gold) in desert_tokens {
        items.push(PayItem {
            is_card: false,
            idx: tok_idx,
            gold,
            single_use_gold: false,
            opp_cost: 1 + (gold / 2) as u16,
        });
    }

    let n = items.len();
    if n == 0 {
        return None;
    }

    let selected: Vec<PayItem> = if n <= 10 {
        type PaymentKey = (usize, usize, u16, u8, usize);
        let has_double_use = usize::from(double_use_idx.is_some());
        let mut best: Option<(PaymentKey, u32)> = None;
        for mask in 1u32..(1u32 << n) {
            let mut gold = 0u16;
            let mut single_use = 0usize;
            let mut opp_cost = 0u16;
            let mut count = 0usize;
            for (bit, item) in items.iter().enumerate() {
                if (mask & (1u32 << bit)) != 0 {
                    gold += item.gold as u16;
                    if item.single_use_gold {
                        single_use += 1;
                    }
                    opp_cost += item.opp_cost;
                    count += 1;
                }
            }
            if gold < cost as u16 {
                continue;
            }
            let trashed_su = single_use.saturating_sub(has_double_use);
            let used_du = usize::from(single_use > 0 && has_double_use > 0);
            let wasted = (gold - cost as u16).min(u8::MAX as u16) as u8;
            let key = (trashed_su, used_du, opp_cost, wasted, count);
            if best.is_none_or(|(best_key, _)| key < best_key) {
                best = Some((key, mask));
            }
        }
        let (_, mask) = best?;
        items
            .iter()
            .enumerate()
            .filter_map(|(bit, &item)| {
                ((mask & (1u32 << bit)) != 0).then_some(item)
            })
            .collect()
    } else {
        items.sort_unstable_by_key(|it| {
            (it.single_use_gold, it.opp_cost, std::cmp::Reverse(it.gold))
        });
        let mut gold = 0u16;
        let mut chosen = Vec::new();
        for it in items {
            chosen.push(it);
            gold += it.gold as u16;
            if gold >= cost as u16 {
                break;
            }
        }
        if gold < cost as u16 {
            return None;
        }
        chosen
    };

    let mut cards = Vec::new();
    let mut tokens = Vec::new();
    let mut needs_double_use = false;
    for it in selected {
        if it.is_card {
            cards.push(it.idx);
            if it.single_use_gold {
                needs_double_use = true;
            }
        } else {
            tokens.push(it.idx);
        }
    }
    if needs_double_use && let Some(du_idx) = double_use_idx {
        tokens.push(du_idx);
    }
    Some((cards, tokens))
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

    #[test]
    fn test_minimal_buy_payment_and_desert_tokens() {
        let rng = &mut rand::rng();
        let mut game = GameState::new(2, "easy1", rng).unwrap();
        let captain = Card {
            movement: [0, 0, 3],
            single_use: false,
            action: None,
        };
        let chest = Card {
            movement: [0, 4, 0],
            single_use: true,
            action: None,
        };
        // Shop(0) is Scout (cost 2). With [D1, W3, Chest(1x)], should only spend D1.
        game.players[0].hand = vec![Card::traveler(), captain, chest];
        let buys = valid_buy_actions(&game);
        let scout_buy = buys
            .iter()
            .find(|b| matches!(b.index, crate::game::BuyIndex::Shop(0)))
            .unwrap();
        assert_eq!(scout_buy.cards, vec![0]);
        assert!(scout_buy.tokens.is_empty());

        // With empty hand and a Desert(1) token, can still buy Scout (cost 2).
        game.players[0].hand = vec![];
        game.players[0].tokens = vec![BonusToken::Desert(1)];
        let buys = valid_buy_actions(&game);
        let token_buy = buys
            .iter()
            .find(|b| matches!(b.index, crate::game::BuyIndex::Shop(0)))
            .unwrap();
        assert!(token_buy.cards.is_empty());
        assert_eq!(token_buy.tokens, vec![0]);
    }

    #[test]
    fn test_end_of_turn_holds_strong_cards_without_deadlock() {
        let rng = &mut rand::rng();
        let mut game = GameState::new(2, "easy1", rng).unwrap();
        let captain = Card {
            movement: [0, 0, 3],
            single_use: false,
            action: None,
        };
        // [W3, J1] -> discard only J1 (index 1), holding W3.
        game.players[0].hand = vec![captain, Card::explorer()];
        match end_of_turn_action(&game, false) {
            PlayerAction::Discard(idxs) => assert_eq!(idxs, vec![1]),
            other => panic!("Expected Discard([1]), got {other:?}"),
        }
        // [W3] -> FinishTurn (hold W3).
        game.players[0].hand = vec![captain];
        assert!(matches!(
            end_of_turn_action(&game, false),
            PlayerAction::FinishTurn
        ));
        // 4 strong cards -> discard 2 so at least 2 fresh cards are drawn.
        game.players[0].hand = vec![captain, captain, captain, captain];
        match end_of_turn_action(&game, false) {
            PlayerAction::Discard(idxs) => assert_eq!(idxs.len(), 2),
            other => panic!("Expected Discard of 2 cards, got {other:?}"),
        }

        // On a Jungle-only map, W3 is irrelevant and should be discarded.
        let j_map = HexMap::from_test_nodes(
            &[
                (0, 0, Terrain::Jungle, 1, 0),
                (1, 0, Terrain::Jungle, 1, 0),
                (2, 0, Terrain::Jungle, 1, 1),
            ],
            1,
        );
        let mut p = Player::new(AxialCoord { q: 0, r: 0 }, rng);
        p.hand = vec![captain];
        let j_game = GameState::from_parts(j_map, vec![p], 0);
        match end_of_turn_action(&j_game, false) {
            PlayerAction::Discard(idxs) => assert_eq!(idxs, vec![0]),
            other => panic!("Expected Discard([0]), got {other:?}"),
        }
    }

    #[test]
    fn test_unique_swamp_card_combos() {
        let rng = &mut rand::rng();
        let map = HexMap::from_test_nodes(
            &[(0, 0, Terrain::Jungle, 1, 0), (1, 0, Terrain::Swamp, 1, 1)],
            1,
        );
        let mut p = Player::new(AxialCoord { q: 0, r: 0 }, rng);
        p.hand = vec![Card::explorer(), Card::traveler(), Card::traveler()];
        let game = GameState::from_parts(map, vec![p], 0);
        let cands = all_move_candidates(&game, false, true);
        // Should generate 2 distinct Swamp(1) discard choices: Explorer or Traveler.
        assert_eq!(cands.len(), 2);
    }
}
