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
        rng: &mut dyn rand::Rng,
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

/// Like `safe_trash_indices`, but returns at most one index per distinct card
/// in hand (avoiding duplicate branches when searching single-card trashes).
pub(super) fn unique_safe_trash_indices(me: &Player) -> Vec<usize> {
    let mut idxs = safe_trash_indices(me);
    idxs.sort_unstable_by_key(|&i| (me.hand[i], i));
    idxs.dedup_by_key(|&mut i| me.hand[i]);
    idxs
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
    for (nbr_idx, dir) in game.graph.neighbor_indices(my_idx) {
        add_single_step_moves_for_node(
            my_idx,
            nbr_idx,
            dir,
            game,
            include_caves,
            all_card_combos,
            &mut candidates,
        );
    }
    candidates
}

pub(super) fn valid_move_actions(game: &GameState) -> Vec<MoveAction> {
    all_move_candidates(game, true, false)
        .into_iter()
        .map(|cand| cand.action)
        .collect()
}

#[cfg(test)]
pub(super) fn single_step_move_for_node(
    my_idx: usize,
    node_idx: usize,
    dir: HexDirection,
    game: &GameState,
    include_caves: bool,
) -> Option<MoveCandidate> {
    let mut out = Vec::new();
    add_single_step_moves_for_node(
        my_idx,
        node_idx,
        dir,
        game,
        include_caves,
        false,
        &mut out,
    );
    out.into_iter().next()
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

/// Generate single-step move(s) for a cave, swamp barrier, swamp, or village
/// neighbor. When `all_combos` is true, emits all unique card-index
/// combinations for cost 1–2; otherwise emits a single heuristic choice.
fn add_single_step_moves_for_node(
    my_idx: usize,
    node_idx: usize,
    dir: HexDirection,
    game: &GameState,
    include_caves: bool,
    all_combos: bool,
    out: &mut Vec<MoveCandidate>,
) {
    let me = game.curr_player();
    let hand = &me.hand;
    let Some(from_node) = game.map.node_at_idx(my_idx) else {
        return;
    };
    let Some(node) = game.map.node_at_idx(node_idx) else {
        return;
    };
    if let Some(barrier_idx) = game
        .barrier_index(from_node.board_idx as usize, node.board_idx as usize)
    {
        let barrier = &game.barriers[barrier_idx];
        let cost = barrier.cost as usize;
        if !matches!(barrier.terrain, Terrain::Swamp) || cost > hand.len() {
            return;
        }
        let combos = select_card_combos(hand, cost, None, all_combos);
        for cards in combos {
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
            select_card_combos(hand, cost, None, all_combos)
        }
        Terrain::Village => {
            if hand.len() < cost || me.num_cards() < 4 + cost {
                return;
            }
            select_card_combos(hand, cost, Some(me.sum_movement()), all_combos)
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

/// Select either a single heuristic card combination (`all_combos = false`) or
/// all unique card combinations for cost 1–2 (`all_combos = true`). When
/// `village_sums` is `Some(sums)`, restricts to starter cards whose combined
/// removal keeps all movement sums > 0.
fn select_card_combos(
    hand: &[Card],
    cost: usize,
    village_sums: Option<[u8; 3]>,
    all_combos: bool,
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
    if all_combos && cost == 1 {
        let mut seen: Vec<Card> = Vec::new();
        let mut out = Vec::new();
        for i in eligible {
            if !seen.contains(&hand[i]) {
                seen.push(hand[i]);
                out.push(vec![i]);
            }
        }
        return out;
    }
    if all_combos && cost == 2 {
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
        return out;
    }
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

pub(super) const MAX_KEEP_CARDS: usize = 2;

pub(super) fn useful_max_movement(card: &Card, terrains: [bool; 3]) -> u8 {
    (0..3)
        .filter(|&t| terrains[t])
        .map(|t| card.movement[t])
        .max()
        .unwrap_or(0)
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

    // Keep up to `MAX_KEEP_CARDS` strong, still-relevant cards for next turn,
    // always drawing at least 2 fresh cards to avoid deadlocking.
    let mut keep_idxs: Vec<usize> = me
        .hand
        .iter()
        .enumerate()
        .filter_map(|(i, c)| {
            let useful = c.action.is_some()
                || useful_max_movement(c, terrains) >= 2
                || (!near_finish && c.gold_value() >= 4)
                || (save_gold && c.gold_value() >= 2);
            useful.then_some(i)
        })
        .collect();
    if keep_idxs.len() > MAX_KEEP_CARDS {
        // Keep the highest-value cards.
        keep_idxs.sort_unstable_by(|&a, &b| {
            let ca = &me.hand[a];
            let cb = &me.hand[b];
            let ka = (
                save_gold && ca.gold_value() >= 2,
                ca.action.is_some(),
                useful_max_movement(ca, terrains),
                ca.gold_value(),
                ca.movement.iter().sum::<u8>(),
            );
            let kb = (
                save_gold && cb.gold_value() >= 2,
                cb.action.is_some(),
                useful_max_movement(cb, terrains),
                cb.gold_value(),
                cb.movement.iter().sum::<u8>(),
            );
            kb.cmp(&ka)
        });
        keep_idxs.truncate(MAX_KEEP_CARDS);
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
    let max_cash: u16 = me
        .hand
        .iter()
        .map(|c| c.gold_value() as u16)
        .chain(desert_tokens.iter().map(|&(_, g)| g as u16))
        .sum();
    let buyable: Vec<_> = game
        .buyable_cards(game.has_open_shop())
        .filter(|(_, c)| (c.cost as u16) <= max_cash)
        .map(|(index, c)| (index, c.cost))
        .collect();
    if buyable.is_empty() {
        return Vec::new();
    }

    let mut distinct_costs: Vec<u8> = Vec::new();
    for &(_, cost) in &buyable {
        if !distinct_costs.contains(&cost) {
            distinct_costs.push(cost);
        }
    }
    let payments = best_buy_payments(
        &me.hand,
        &desert_tokens,
        double_use_idx,
        max_cash,
        &distinct_costs,
    );
    buyable
        .into_iter()
        .filter_map(|(index, cost)| {
            let pay = payments.iter().find(|p| p.cost == cost)?;
            Some(BuyCardAction {
                cards: pay.cards.clone(),
                tokens: pay.tokens.clone(),
                index,
            })
        })
        .collect()
}

struct BuyPayment {
    cost: u8,
    cards: Vec<usize>,
    tokens: Vec<usize>,
}

/// Find minimal-opportunity-cost payments (hand card indices, token indices)
/// for each requested half-gold cost in `costs`, scanning subsets at most once.
fn best_buy_payments(
    hand: &[Card],
    desert_tokens: &[(usize, u8)],
    double_use_idx: Option<usize>,
    max_cash: u16,
    costs: &[u8],
) -> Vec<BuyPayment> {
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
        return Vec::new();
    }

    let build_payment = |cost: u8, selected: &[PayItem]| {
        let mut cards = Vec::new();
        let mut tokens = Vec::new();
        let mut needs_double_use = false;
        for &it in selected {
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
        BuyPayment {
            cost,
            cards,
            tokens,
        }
    };

    let mut out = Vec::with_capacity(costs.len());
    if n <= 10 {
        let has_double_use = usize::from(double_use_idx.is_some());
        // DP over subset bitmasks in O(1) per mask: (gold, single_use, opp_cost).
        let mut dp = [(0u16, 0u8, 0u16); 1024];
        // For each exact gold total, store the best (trashed_su, used_du,
        // opp_cost, count, mask). Within a fixed gold total, wasted = gold - cost
        // is constant across all subsets, so the best subset for a given gold
        // total is independent of the target cost.
        type GoldKey = (usize, usize, u16, u32);
        let mut best_for_gold: Vec<Option<(GoldKey, u32)>> =
            vec![None; max_cash as usize + 1];

        for mask in 1u32..(1u32 << n) {
            let bit = mask.trailing_zeros() as usize;
            let prev = (mask & (mask - 1)) as usize;
            let (pg, psu, popp) = dp[prev];
            let it = items[bit];
            let gold = pg + it.gold as u16;
            let single_use = psu + u8::from(it.single_use_gold);
            let opp_cost = popp + it.opp_cost;
            dp[mask as usize] = (gold, single_use, opp_cost);

            let su = single_use as usize;
            let trashed_su = su.saturating_sub(has_double_use);
            let used_du = usize::from(su > 0 && has_double_use > 0);
            let key: GoldKey =
                (trashed_su, used_du, opp_cost, mask.count_ones());
            let slot = &mut best_for_gold[gold as usize];
            if slot.is_none_or(|(best_key, _)| key < best_key) {
                *slot = Some((key, mask));
            }
        }

        type PaymentKey = (usize, usize, u16, u8, u32);
        let mut selected = Vec::with_capacity(n);
        for &cost in costs {
            let mut best: Option<(PaymentKey, u32)> = None;
            for (gold, entry) in
                best_for_gold.iter().enumerate().skip(cost as usize)
            {
                let Some(&((trashed_su, used_du, opp_cost, count), mask)) =
                    entry.as_ref()
                else {
                    continue;
                };
                let wasted = (gold - cost as usize).min(u8::MAX as usize) as u8;
                let key: PaymentKey =
                    (trashed_su, used_du, opp_cost, wasted, count);
                if best.is_none_or(|(best_key, _)| key < best_key) {
                    best = Some((key, mask));
                }
            }
            if let Some((_, mask)) = best {
                selected.clear();
                for (bit, &item) in items.iter().enumerate() {
                    if (mask & (1u32 << bit)) != 0 {
                        selected.push(item);
                    }
                }
                out.push(build_payment(cost, &selected));
            }
        }
    } else {
        items.sort_unstable_by_key(|it| {
            (it.single_use_gold, it.opp_cost, std::cmp::Reverse(it.gold))
        });
        for &cost in costs {
            let mut gold = 0u16;
            let mut end = 0usize;
            for (idx, it) in items.iter().enumerate() {
                gold += it.gold as u16;
                end = idx + 1;
                if gold >= cost as u16 {
                    break;
                }
            }
            if gold >= cost as u16 {
                out.push(build_payment(cost, &items[..end]));
            }
        }
    }
    out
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

        // Multi-cost single-pass payment: with [D1, J1, J1, W3], cost 2 uses
        // [D1] (opp_cost 0), cost 4 uses [D1, J1, J1] (opp_cost 2), not W3 (3).
        game.players[0].tokens.clear();
        game.players[0].hand = vec![
            Card::traveler(),
            Card::explorer(),
            Card::explorer(),
            captain,
        ];
        let buys = valid_buy_actions(&game);
        let cost2 = buys
            .iter()
            .find(|b| matches!(b.index, crate::game::BuyIndex::Shop(0)))
            .unwrap();
        assert_eq!(cost2.cards, vec![0]);
        let cost4 = buys
            .iter()
            .find(|b| {
                matches!(b.index, crate::game::BuyIndex::Shop(i) if game.shop[i].cost == 4)
            })
            .unwrap();
        assert_eq!(cost4.cards, vec![0, 1, 2]);
    }

    #[test]
    fn test_unique_safe_trash_indices_dedups_identical_cards() {
        let rng = &mut rand::rng();
        let mut p = Player::new(AxialCoord { q: 0, r: 0 }, rng);
        p.trashes = 2;
        p.hand = vec![Card::explorer(), Card::explorer(), Card::traveler()];
        p.discard = vec![Card::sailor(), Card::traveler()];
        assert_eq!(safe_trash_indices(&p).len(), 3);
        let mut uniq = unique_safe_trash_indices(&p);
        uniq.sort_unstable();
        assert_eq!(uniq, vec![0, 2]);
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
