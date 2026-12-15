use rand::Rng;
use std::collections::HashMap;
use std::rc::Rc;

use crate::agent::common::*;
use crate::cards::{Card, CardAction};
use crate::data::{AxialCoord, Barrier, BonusToken, Node, Terrain};
use crate::game::{DrawAction, GameState, MoveAction, PlayerAction};
use crate::player::Player;

/// Distinct strategic biases built on top of `DynamicCostScorer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Personality {
    /// Default all-around strong planner.
    Balanced,
    /// Actively parks on choke points and forward hexes ahead of opponents.
    Blocker,
    /// Pushes for an early lead, burning tokens/single-use cards and barriers.
    Racer,
    /// Routes through Villages and buys trash cards to trim the deck toward 4.
    Trasher,
    /// Plays patiently early to pool gold and buy expensive powerhouse cards.
    Banker,
    /// Detours toward caves to collect and combo bonus tokens.
    Spelunker,
}

#[derive(Clone, Copy)]
struct PersonalityBias {
    dist_weight: f64,
    early_dist_scale: f64,
    early_hex_rush: f64,
    early_buy_penalty: f64,
    hoard_scale: f64,
    barrier_bonus: f64,
    block_scale: f64,
    village_per_card: f64,
    slim_deck_scale: f64,
    trash_card_weight: f64,
    early_gold_scale: f64,
    hold_early_gold: bool,
    cave_scale: f64,
}

impl PersonalityBias {
    fn for_personality(p: Personality) -> Self {
        let base = Self {
            dist_weight: 1.0,
            early_dist_scale: 1.0,
            early_hex_rush: 0.0,
            early_buy_penalty: 0.0,
            hoard_scale: 1.0,
            barrier_bonus: 100.0,
            block_scale: 0.0,
            village_per_card: 0.9,
            slim_deck_scale: 0.0,
            trash_card_weight: 1.0,
            early_gold_scale: 0.0,
            hold_early_gold: false,
            cave_scale: 0.0,
        };
        match p {
            Personality::Balanced => base,
            Personality::Blocker => Self {
                block_scale: 1.0,
                ..base
            },
            Personality::Racer => Self {
                dist_weight: 1.25,
                early_dist_scale: 1.2,
                early_hex_rush: 4500.0,
                early_buy_penalty: 6000.0,
                hoard_scale: 0.3,
                barrier_bonus: 900.0,
                ..base
            },
            Personality::Trasher => Self {
                village_per_card: 0.2,
                slim_deck_scale: 1.0,
                trash_card_weight: 2.2,
                ..base
            },
            Personality::Banker => Self {
                early_dist_scale: 0.3,
                hoard_scale: 1.2,
                early_gold_scale: 1.0,
                hold_early_gold: true,
                ..base
            },
            Personality::Spelunker => Self {
                hoard_scale: 1.35,
                cave_scale: 1.0,
                ..base
            },
        }
    }

    fn effective_dist_weight(&self, round_idx: usize) -> f64 {
        let t = (round_idx.min(5) as f64) / 5.0;
        let early_mult =
            self.early_dist_scale + (1.0 - self.early_dist_scale) * t;
        self.dist_weight * early_mult
    }
}

trait GameScorer {
    fn compute_dists(&self, game: &GameState) -> Vec<f64>;
    fn score_game_state(
        &self,
        game: &GameState,
        dists: &[f64],
        ctx: &SearchContext,
        sprint: bool,
    ) -> f64;
    fn needs_dist_update(
        &self,
        action: &PlayerAction,
        prev_num_cards: usize,
        next_num_cards: usize,
        prev_barriers: usize,
        next_barriers: usize,
    ) -> bool;
    fn hold_early_gold(&self) -> bool {
        false
    }
    fn uses_block_scores(&self) -> bool {
        false
    }
    fn uses_cave_scores(&self) -> bool {
        false
    }
}

pub(super) struct TurnPlanner<S>(S);

impl TurnPlanner<StaticDistanceScorer> {
    pub(super) fn static_distance(cost_exponent: i32) -> Self {
        Self(StaticDistanceScorer { cost_exponent })
    }
}

impl TurnPlanner<DynamicCostScorer> {
    pub(super) fn dynamic_cost(personality: Personality) -> Self {
        Self(DynamicCostScorer {
            bias: PersonalityBias::for_personality(personality),
        })
    }
}

impl<S: GameScorer> Agent for TurnPlanner<S> {
    fn choose_action(
        &self,
        game: &GameState,
        _rng: &mut dyn Rng,
    ) -> PlayerAction {
        choose_best_action(&self.0, game)
    }
}

fn base_score(game: &GameState, dists: &[f64]) -> f64 {
    let me = game.curr_player();
    if game.map.is_finish(me.position) {
        return 100_000.0 + (me.broken_barriers.len() as f64) * 1000.0;
    }
    let my_idx = game.map.node_idx(me.position).unwrap();
    (me.tokens.len() as f64) * 10.0
        + (me.broken_barriers.len() as f64) * 100.0
        + dists[my_idx] * -1000.0
}

pub(super) struct StaticDistanceScorer {
    // Score single-hex distances as node.cost^cost_exponent.
    cost_exponent: i32,
}

impl GameScorer for StaticDistanceScorer {
    fn compute_dists(&self, game: &GameState) -> Vec<f64> {
        if self.cost_exponent == 0 {
            game.graph.dists.iter().map(|&d| d as f64).collect()
        } else {
            game.graph.distances_to_finish(&game.map, 0, |node: &Node| {
                (node.cost as f64).powi(self.cost_exponent)
            })
        }
    }

    fn score_game_state(
        &self,
        game: &GameState,
        dists: &[f64],
        _ctx: &SearchContext,
        _sprint: bool,
    ) -> f64 {
        base_score(game, dists) + score_player_cards(game.curr_player())
    }

    fn needs_dist_update(
        &self,
        _action: &PlayerAction,
        _prev_num_cards: usize,
        _next_num_cards: usize,
        _prev_barriers: usize,
        _next_barriers: usize,
    ) -> bool {
        false
    }
}

fn score_player_cards(player: &Player) -> f64 {
    player.cards_iter().map(score_card).sum()
}

fn score_card(card: &Card) -> f64 {
    match card.action {
        None => card.movement.iter().sum::<u8>() as f64,
        Some(CardAction::FreeMove) => 5.0,
        Some(CardAction::Draw(n)) => 2.0 * (n as f64),
        Some(CardAction::DrawAndTrash(n)) => 3.0 * (n as f64),
        Some(CardAction::FreeBuy) => 4.0,
    }
}

/// Precomputed expected-cards-to-traverse weights per (terrain, cost) for a
/// player's deck.
struct TraversalCosts {
    // [jungle, desert, water][cost 0..=4]
    movement: [[f64; 5]; 3],
    swamp_per_card: f64,
    village_per_card: f64,
    impassable: f64,
}

impl TraversalCosts {
    fn from_player(player: &Player, bias: &PersonalityBias) -> Self {
        let mut capacity = [[0.0f64; 5]; 3];
        let mut deck_weight = 0.0f64;
        let mut extra_draws = 0.0f64;
        let mut future_trashes = 0.0f64;
        let num_cards = player.num_cards();
        for card in player.cards_iter() {
            // Discount single-use cards so buying them doesn't over-credit
            // permanent deck strength and spending them isn't over-penalized.
            let w = if card.single_use { 0.5 } else { 1.0 };
            match card.action {
                None => {
                    deck_weight += w;
                    for (t, &mv) in card.movement.iter().enumerate() {
                        let max_c = (mv as usize).min(4);
                        for (c, cell) in
                            capacity[t][1..=max_c].iter_mut().enumerate()
                        {
                            let cost = (c + 1) as f64;
                            // Diminishing returns for excess movement since hex
                            // paths don't always run straight in one terrain.
                            let eff = 1.0 + 0.6 * (mv as f64 - cost) / cost;
                            *cell += w * eff;
                        }
                    }
                }
                Some(CardAction::FreeMove) => {
                    deck_weight += w;
                    for row in &mut capacity {
                        for cell in &mut row[1..] {
                            *cell += w;
                        }
                    }
                }
                Some(CardAction::Draw(n)) => {
                    extra_draws += w * (n.saturating_sub(1) as f64);
                }
                Some(CardAction::DrawAndTrash(n)) => {
                    extra_draws += w * (n.saturating_sub(1) as f64);
                    future_trashes += w * (n as f64) * bias.trash_card_weight;
                }
                Some(CardAction::FreeBuy) => {
                    // Transmitter converts into a top-tier card from storage.
                    deck_weight += w;
                    for row in &mut capacity {
                        row[1] += w * 1.8;
                        row[2] += w * 1.2;
                        row[3] += w * 0.9;
                    }
                }
            }
        }
        // Account for future deck thinning from DrawAndTrash cards when deck has
        // excess starter cards.
        let excess_cards = (num_cards.saturating_sub(4)) as f64;
        let thinning = future_trashes.min(excess_cards * 0.6);
        let eff_deck = (deck_weight - thinning * 0.6).max(1.0);
        let draw_mult = (1.0 + extra_draws / eff_deck.max(4.0)).min(2.5);

        let inv_cap = |cap: f64| {
            let expected = (cap / eff_deck) * draw_mult;
            1.0 / expected.max(0.04)
        };
        let impassable = inv_cap(0.0);
        let mut movement = [[impassable; 5]; 3];
        for t in 0..3 {
            movement[t][0] = 1.0;
            for c in 1..=4 {
                movement[t][c] = inv_cap(capacity[t][c]);
            }
        }
        let village_per_card = if num_cards > 4 {
            bias.village_per_card
        } else {
            1.4
        };
        Self {
            movement,
            swamp_per_card: 1.15,
            village_per_card,
            impassable,
        }
    }

    fn cost_for_terrain(&self, terrain: Terrain, cost: u8) -> f64 {
        if let Some(t) = terrain.move_index() {
            return self.movement[t]
                .get(cost as usize)
                .copied()
                .unwrap_or(self.impassable);
        }
        match terrain {
            Terrain::Swamp => (cost as f64) * self.swamp_per_card,
            Terrain::Village => (cost as f64) * self.village_per_card,
            _ => self.impassable,
        }
    }

    fn cost_for_node(&self, node: &Node) -> f64 {
        self.cost_for_terrain(node.terrain, node.cost)
    }

    fn cost_for_barrier(&self, barrier: &Barrier) -> f64 {
        self.cost_for_terrain(barrier.terrain, barrier.cost)
    }
}

fn token_score(token: BonusToken) -> f64 {
    match token {
        BonusToken::Jungle(1) | BonusToken::Water(1) => 400.0,
        BonusToken::Desert(1) => 550.0,
        BonusToken::Jungle(2) | BonusToken::Water(2) => 700.0,
        BonusToken::Desert(2) => 850.0,
        BonusToken::Jungle(v) | BonusToken::Water(v) => 350.0 * (v as f64),
        BonusToken::Desert(v) => 425.0 * (v as f64),
        BonusToken::FreeMove => 900.0,
        BonusToken::SwapSymbol | BonusToken::DoubleUse => 750.0,
        BonusToken::DrawCard => 700.0,
        BonusToken::TrashCard => 550.0,
        BonusToken::ReplaceHand => 500.0,
        BonusToken::ShareHex => 300.0,
    }
}

fn hand_carryover_score(
    player: &Player,
    terrains: [bool; 3],
    save_early_gold: bool,
) -> f64 {
    let mut top = [0.0f64; MAX_KEEP_CARDS];
    for c in &player.hand {
        let max_useful = useful_max_movement(c, terrains);
        let mut v = match c.action {
            Some(CardAction::FreeMove) => 250.0,
            // Don't credit FreeBuy/Draw carryover so they are played promptly.
            Some(_) => 0.0,
            None if c.single_use && max_useful >= 3 => {
                260.0 * (max_useful as f64)
            }
            None if max_useful >= 2 => 50.0 * (max_useful.min(5) as f64),
            None => 0.0,
        };
        if save_early_gold && c.gold_value() >= 2 {
            v = v.max(1200.0 * (c.gold_value() as f64));
        }
        if v > top[0] {
            top[1] = top[0];
            top[0] = v;
        } else if v > top[1] {
            top[1] = v;
        }
    }
    top[0] + top[1]
}

fn is_sprint(game: &GameState, min_opp_dist: i32) -> bool {
    let my_idx = game.map.node_idx(game.curr_player().position).unwrap();
    game.graph.dists[my_idx] <= 3 || min_opp_dist <= 4
}

pub(super) struct DynamicCostScorer {
    bias: PersonalityBias,
}

impl GameScorer for DynamicCostScorer {
    fn compute_dists(&self, game: &GameState) -> Vec<f64> {
        let costs = TraversalCosts::from_player(game.curr_player(), &self.bias);
        game.graph.distances_to_finish_with_barriers(
            &game.map,
            0,
            &game.barriers,
            |node: &Node| costs.cost_for_node(node),
            |barrier: &Barrier| costs.cost_for_barrier(barrier),
        )
    }

    fn score_game_state(
        &self,
        game: &GameState,
        dists: &[f64],
        ctx: &SearchContext,
        sprint: bool,
    ) -> f64 {
        let me = game.curr_player();
        if game.map.is_finish(me.position) {
            return 100_000.0 + (me.broken_barriers.len() as f64) * 1000.0;
        }
        let my_idx = game.map.node_idx(me.position).unwrap();
        let hoard_mult = if sprint { 0.1 } else { self.bias.hoard_scale };

        let tokens_val: f64 =
            me.tokens.iter().map(|&t| token_score(t)).sum::<f64>() * hoard_mult;
        let save_early_gold =
            self.bias.hold_early_gold && !sprint && game.round_idx < 5;
        let hand_val = hand_carryover_score(me, ctx.terrains, save_early_gold)
            * hoard_mult;

        let mut extra = 0.0;

        // Blocker: bonus for occupying choke points directly ahead of opponents.
        if self.bias.block_scale > 0.0 && !sprint {
            extra += ctx.block_scores[my_idx] * self.bias.block_scale;
        }

        // Spelunker: bonus for positioning adjacent to unvisited caves.
        if self.bias.cave_scale > 0.0 && !sprint {
            extra += ctx.cave_scores[my_idx] * self.bias.cave_scale;
        }

        // Racer: rush raw hex distance and resist early shopping in rounds 0..5.
        if self.bias.early_hex_rush > 0.0 && game.round_idx < 5 {
            let rush_mult = (5 - game.round_idx) as f64 / 5.0;
            extra += (game.graph.dists[my_idx] as f64)
                * -self.bias.early_hex_rush
                * rush_mult;
        }
        if self.bias.early_buy_penalty > 0.0 && game.round_idx < 5 {
            let rush_mult = (5 - game.round_idx) as f64 / 5.0;
            let bought_now =
                me.discard.len().saturating_sub(ctx.initial_discard_len);
            extra -=
                (bought_now as f64) * self.bias.early_buy_penalty * rush_mult;
        }

        // Trasher: reward trimming starter cards and shrinking deck toward 4.
        if self.bias.slim_deck_scale > 0.0 && !sprint {
            let excess = me.num_cards().saturating_sub(4) as f64;
            let starters = me
                .cards_iter()
                .filter(|c| {
                    c.action.is_none() && c.movement.iter().sum::<u8>() == 1
                })
                .count() as f64;
            extra -=
                (excess * 450.0 + starters * 750.0) * self.bias.slim_deck_scale;
        }

        // Banker: reward early gold & powerhouse cards in rounds 0..=5.
        if self.bias.early_gold_scale > 0.0 && !sprint && game.round_idx < 6 {
            let horizon = (6 - game.round_idx) as f64 / 6.0;
            let gold_power: f64 = me
                .cards_iter()
                .filter(|c| c.movement[1] >= 2)
                .map(|c| {
                    let w = if c.single_use { 0.7 } else { 1.0 };
                    w * (c.movement[1] as f64)
                })
                .sum();
            let big_cards: f64 = me
                .cards_iter()
                .filter(|c| {
                    c.movement.iter().sum::<u8>() >= 4
                        || matches!(
                            c.action,
                            Some(
                                CardAction::FreeMove
                                    | CardAction::FreeBuy
                                    | CardAction::Draw(2)
                            )
                        )
                })
                .count() as f64;
            extra += horizon
                * (gold_power.ln_1p() * 5500.0 + big_cards * 4500.0)
                * self.bias.early_gold_scale;
        }

        let dist_w = self.bias.effective_dist_weight(game.round_idx);
        tokens_val
            + hand_val
            + extra
            + (me.broken_barriers.len() as f64) * self.bias.barrier_bonus
            + dists[my_idx] * -1000.0 * dist_w
    }

    fn needs_dist_update(
        &self,
        action: &PlayerAction,
        prev_num_cards: usize,
        next_num_cards: usize,
        prev_barriers: usize,
        next_barriers: usize,
    ) -> bool {
        matches!(action, PlayerAction::BuyCard(_) | PlayerAction::Trash(_))
            || prev_num_cards != next_num_cards
            || prev_barriers != next_barriers
    }

    fn hold_early_gold(&self) -> bool {
        self.bias.hold_early_gold
    }

    fn uses_block_scores(&self) -> bool {
        self.bias.block_scale > 0.0
    }

    fn uses_cave_scores(&self) -> bool {
        self.bias.cave_scale > 0.0
    }
}

/// Precompute per-hex blocking bonuses based on opponents' choke points.
fn compute_block_scores(game: &GameState) -> Vec<f64> {
    let n = game.map.num_nodes();
    let mut scores = vec![0.0f64; n];
    let my_idx = game.map.node_idx(game.curr_player().position).unwrap();
    let my_dist = game.graph.dists[my_idx];

    for (i, opp) in game.players.iter().enumerate() {
        if i == game.curr_player_idx {
            continue;
        }
        let Some(opp_idx) = game.map.node_idx(opp.position) else {
            continue;
        };
        let opp_dist = game.graph.dists[opp_idx];
        // Only focus on opponents close enough to interfere with.
        if opp_dist == 0 || opp_dist > my_dist + 6 || opp_dist + 4 < my_dist {
            continue;
        }
        let share_mult = if opp.token_index(BonusToken::ShareHex).is_some() {
            0.4
        } else {
            1.0
        };
        // Step 1: opponent's immediate forward neighbors.
        let forward1: Vec<usize> = game
            .graph
            .neighbor_indices(opp_idx)
            .filter_map(|(u, _)| {
                let node = game.map.node_at_idx(u)?;
                (node.is_passable() && game.graph.dists[u] < opp_dist)
                    .then_some(u)
            })
            .collect();
        let step1_bonus = match forward1.len() {
            1 => 2800.0,
            2 => 1500.0,
            _ => 700.0,
        };
        for &u in &forward1 {
            scores[u] += step1_bonus * share_mult;
        }

        // Step 2: bottlenecks 2 steps ahead of the opponent.
        let mut forward2: Vec<usize> = Vec::new();
        for &u in &forward1 {
            let ud = game.graph.dists[u];
            for (v, _) in game.graph.neighbor_indices(u) {
                if let Some(node) = game.map.node_at_idx(v)
                    && node.is_passable()
                    && game.graph.dists[v] < ud
                    && !forward2.contains(&v)
                {
                    forward2.push(v);
                }
            }
        }
        let step2_bonus = match forward2.len() {
            1 => 1800.0,
            2 => 800.0,
            _ => 0.0,
        };
        if step2_bonus > 0.0 {
            for &v in &forward2 {
                scores[v] += step2_bonus * share_mult;
            }
        }
    }
    scores
}

/// Precompute per-hex proximity bonuses for unvisited caves with tokens.
fn compute_cave_scores(game: &GameState) -> Vec<f64> {
    let n = game.map.num_nodes();
    let mut scores = vec![0.0f64; n];
    for (cave_idx, (pos, node)) in game.map.all_nodes().enumerate() {
        if node.terrain != Terrain::Cave || !game.can_visit_cave(pos) {
            continue;
        }
        for (nbr1, _) in game.graph.neighbor_indices(cave_idx) {
            if game.map.node_at_idx(nbr1).is_some_and(Node::is_passable) {
                scores[nbr1] = scores[nbr1].max(1100.0);
                for (nbr2, _) in game.graph.neighbor_indices(nbr1) {
                    if game.map.node_at_idx(nbr2).is_some_and(Node::is_passable)
                    {
                        scores[nbr2] = scores[nbr2].max(400.0);
                    }
                }
            }
        }
    }
    scores
}

#[derive(PartialEq, Eq, Hash)]
struct TurnStateKey {
    position: AxialCoord,
    hand: Vec<Card>,
    new_played: Vec<Card>,
    new_discard: Vec<Card>,
    tokens: Vec<BonusToken>,
    visited_caves: Vec<AxialCoord>,
    barriers_mask: u64,
    trashes: usize,
    can_buy: bool,
}

#[derive(PartialEq, Eq, Hash)]
struct DistsKey {
    barriers_mask: u64,
    // Sorted multiset of (hand + newly played + newly bought) cards; together
    // with the immutable deck/initial piles this uniquely identifies the full
    // deck multiset regardless of which cards moved from hand to played.
    deck_delta: Vec<Card>,
}

struct SearchContext {
    initial_played_len: usize,
    initial_discard_len: usize,
    terrains: [bool; 3],
    min_opp_dist: i32,
    block_scores: Vec<f64>,
    cave_scores: Vec<f64>,
    memo: HashMap<TurnStateKey, (usize, f64)>,
    post_move_memo: HashMap<TurnStateKey, (usize, f64)>,
    dists_cache: HashMap<DistsKey, Rc<Vec<f64>>>,
}

impl SearchContext {
    fn new(game: &GameState, scorer: &impl GameScorer) -> Self {
        let me = game.curr_player();
        Self {
            initial_played_len: me.played.len(),
            initial_discard_len: me.discard.len(),
            terrains: remaining_terrains(game),
            min_opp_dist: min_opponent_dist(game),
            block_scores: if scorer.uses_block_scores() {
                compute_block_scores(game)
            } else {
                Vec::new()
            },
            cave_scores: if scorer.uses_cave_scores() {
                compute_cave_scores(game)
            } else {
                Vec::new()
            },
            memo: HashMap::new(),
            post_move_memo: HashMap::new(),
            dists_cache: HashMap::new(),
        }
    }

    fn barriers_mask(game: &GameState) -> u64 {
        game.barriers.iter().fold(0u64, |mask, b| {
            if b.from_board < 64 {
                mask | (1u64 << b.from_board)
            } else {
                mask
            }
        })
    }

    fn dists_key(&self, game: &GameState) -> DistsKey {
        let me = game.curr_player();
        let mut deck_delta = Vec::with_capacity(
            me.hand.len()
                + (me.played.len() - self.initial_played_len)
                + (me.discard.len() - self.initial_discard_len),
        );
        deck_delta.extend_from_slice(&me.hand);
        deck_delta.extend_from_slice(&me.played[self.initial_played_len..]);
        deck_delta.extend_from_slice(&me.discard[self.initial_discard_len..]);
        deck_delta.sort_unstable();
        DistsKey {
            barriers_mask: Self::barriers_mask(game),
            deck_delta,
        }
    }

    fn state_key(&self, game: &GameState) -> TurnStateKey {
        let me = game.curr_player();
        let mut hand = me.hand.clone();
        hand.sort_unstable();
        let mut new_played = me.played[self.initial_played_len..].to_vec();
        new_played.sort_unstable();
        let mut new_discard = me.discard[self.initial_discard_len..].to_vec();
        new_discard.sort_unstable();
        let mut tokens = me.tokens.clone();
        tokens.sort_unstable();
        let mut visited_caves = me.visited_caves.clone();
        visited_caves.sort_unstable();
        TurnStateKey {
            position: me.position,
            hand,
            new_played,
            new_discard,
            tokens,
            visited_caves,
            barriers_mask: Self::barriers_mask(game),
            trashes: me.trashes,
            can_buy: me.can_buy,
        }
    }
}

const MAX_DEPTH: usize = 5;

fn simulate_action(game: &GameState, action: &PlayerAction) -> GameState {
    let mut simulated_game = game.clone();
    if let Err(e) = simulated_game.process_deterministic_action(action) {
        let p = simulated_game.curr_player();
        panic!(
            "Simulation failed: {e}\n for move: {action:?}\n hand={:?}\n tokens={:?}",
            p.hand, p.tokens
        );
    }
    // Prevent peeking/cheating with hidden cave bonus tokens during lookahead:
    // keep the token count (+1) for scoring, but make the token inert inside search.
    if let PlayerAction::Move(mv) = action
        && mv.cards.is_empty()
        && mv.tokens.is_empty()
        && let Some(tok) = simulated_game.players
            [simulated_game.curr_player_idx]
            .tokens
            .last_mut()
    {
        *tok = BonusToken::TrashCard;
    }
    simulated_game
}

fn evaluate_action<S: GameScorer>(
    scorer: &S,
    game: &GameState,
    dists: &[f64],
    action: &PlayerAction,
    next_depth: usize,
    ctx: &mut SearchContext,
) -> f64 {
    let prev_num_cards = game.curr_player().num_cards();
    let prev_barriers = game.barriers.len();
    let simulated_game = simulate_action(game, action);
    let next_num_cards = simulated_game.curr_player().num_cards();
    let next_barriers = simulated_game.barriers.len();
    let post_move =
        matches!(action, PlayerAction::BuyCard(_) | PlayerAction::Trash(_));

    let updated_dists = if scorer.needs_dist_update(
        action,
        prev_num_cards,
        next_num_cards,
        prev_barriers,
        next_barriers,
    ) {
        let dkey = ctx.dists_key(&simulated_game);
        Some(Rc::clone(ctx.dists_cache.entry(dkey).or_insert_with(
            || Rc::new(scorer.compute_dists(&simulated_game)),
        )))
    } else {
        None
    };
    let next_dists: &[f64] =
        updated_dists.as_deref().map_or(dists, Vec::as_slice);
    if post_move {
        // Canonical ordering: BuyCard and Trash do not enable new moves, so any
        // Move actions can happen first. After a BuyCard or Trash, only allow
        // follow-up BuyCard/Trash actions.
        find_best_post_move_score(
            scorer,
            &simulated_game,
            next_dists,
            next_depth,
            ctx,
        )
    } else {
        find_best_score(scorer, &simulated_game, next_dists, next_depth, ctx)
    }
}

fn find_best_post_move_score<S: GameScorer>(
    scorer: &S,
    game: &GameState,
    dists: &[f64],
    depth: usize,
    ctx: &mut SearchContext,
) -> f64 {
    let sprint = is_sprint(game, ctx.min_opp_dist);
    let me = game.curr_player();
    let can_follow_buy = !(sprint && me.deck_size() >= 4)
        && (me.can_buy
            || me
                .hand
                .iter()
                .any(|c| matches!(c.action, Some(CardAction::FreeBuy))));
    let can_follow_trash = me.trashes > 0 && me.num_cards() > 4;
    if depth >= MAX_DEPTH || (!can_follow_buy && !can_follow_trash) {
        return scorer.score_game_state(game, dists, ctx, sprint);
    }

    let key = ctx.state_key(game);
    if let Some(&(prev_depth, prev_score)) = ctx.post_move_memo.get(&key)
        && prev_depth <= depth
    {
        return prev_score;
    }

    let mut best_score = scorer.score_game_state(game, dists, ctx, sprint);
    if can_follow_buy {
        for buy in valid_buy_actions(game) {
            let action = PlayerAction::BuyCard(buy);
            let score =
                evaluate_action(scorer, game, dists, &action, depth + 1, ctx);
            if score > best_score {
                best_score = score;
            }
        }
    }
    if can_follow_trash {
        for i in unique_safe_trash_indices(me) {
            let action = PlayerAction::Trash(vec![i]);
            let score =
                evaluate_action(scorer, game, dists, &action, depth + 1, ctx);
            if score > best_score {
                best_score = score;
            }
        }
    }
    ctx.post_move_memo.insert(key, (depth, best_score));
    best_score
}

fn choose_best_action(
    scorer: &impl GameScorer,
    game: &GameState,
) -> PlayerAction {
    let me = game.curr_player();
    if game.map.is_finish(me.position) {
        return PlayerAction::FinishTurn;
    }

    // Visiting an adjacent cave with tokens is completely free; take it right
    // away so the drawn token can be used on the current turn.
    let my_idx = game.map.node_idx(me.position).unwrap();
    for (dir, pos, node) in game.graph.neighbors_of_idx(&game.map, my_idx) {
        if node.terrain == Terrain::Cave && game.can_visit_cave(pos) {
            return PlayerAction::Move(MoveAction::cave(dir));
        }
    }

    // Hack: to avoid the possibility of an infinite loop of drawing cards,
    // only consider buy/move/trash actions if no draw actions are possible.
    // This also means the agent can't cheat by looking ahead in the deck.
    if let Some(draw) = valid_draw_actions(game).into_iter().next() {
        return PlayerAction::Draw(draw);
    }

    let dists = scorer.compute_dists(game);
    let mut ctx = SearchContext::new(game, scorer);
    let sprint = is_sprint(game, ctx.min_opp_dist);
    let mut best_action = end_of_turn_action(game, scorer.hold_early_gold());
    let mut best_score = scorer.score_game_state(game, &dists, &ctx, sprint);

    for action in all_actions(game, sprint) {
        let score = evaluate_action(scorer, game, &dists, &action, 1, &mut ctx);
        if score > best_score {
            best_score = score;
            best_action = action;
        }
    }
    // Special case: if we'd simply discard 2+ cards, try using ReplaceHand.
    // We don't simulate this because it would "cheat" by looking at the deck.
    if matches!(&best_action, PlayerAction::Discard(idxs) if idxs.len() > 1)
        && let Some(idx) =
            game.curr_player().token_index(BonusToken::ReplaceHand)
    {
        best_action = PlayerAction::Draw(DrawAction {
            card: None,
            token: Some(idx),
        });
    }
    best_action
}

fn find_best_score<S: GameScorer>(
    scorer: &S,
    game: &GameState,
    dists: &[f64],
    depth: usize,
    ctx: &mut SearchContext,
) -> f64 {
    let sprint = is_sprint(game, ctx.min_opp_dist);
    if depth >= MAX_DEPTH || game.map.is_finish(game.curr_player().position) {
        return scorer.score_game_state(game, dists, ctx, sprint);
    }

    let key = ctx.state_key(game);
    if let Some(&(prev_depth, prev_score)) = ctx.memo.get(&key)
        && prev_depth <= depth
    {
        return prev_score;
    }

    let mut best_score = scorer.score_game_state(game, dists, ctx, sprint);
    for action in all_actions(game, sprint) {
        let score =
            evaluate_action(scorer, game, dists, &action, depth + 1, ctx);
        if score > best_score {
            best_score = score;
        }
    }
    ctx.memo.insert(key, (depth, best_score));
    best_score
}

// Get all valid actions for the current player, excluding draw-card actions.
fn all_actions(game: &GameState, sprint: bool) -> Vec<PlayerAction> {
    let mut actions = Vec::new();
    for cand in all_move_candidates(game, true, true) {
        actions.push(PlayerAction::Move(cand.action));
    }
    let me = game.curr_player();
    // Skip futile buys during an endgame sprint when the bought card in discard
    // won't be drawn before the game ends.
    if !(sprint && me.deck_size() >= 4) {
        for buy in valid_buy_actions(game) {
            actions.push(PlayerAction::BuyCard(buy));
        }
    }
    for i in unique_safe_trash_indices(me) {
        actions.push(PlayerAction::Trash(vec![i]));
    }
    actions
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::HexMap;

    #[test]
    fn test_choose_action() {
        let rng = &mut rand::rng();
        let game = GameState::new(2, "first", rng).unwrap();
        let agent = TurnPlanner::static_distance(0);
        let action = agent.choose_action(&game, rng);
        println!("Chosen action: {:?}", action);
    }

    #[test]
    fn test_cave_draw_token_does_not_produce_zero_score() {
        let rng = &mut rand::rng();
        let map = HexMap::from_test_nodes(
            &[
                (-2, 0, Terrain::Cave, 99, 0),
                (-1, 0, Terrain::Jungle, 1, 0),
                (0, 0, Terrain::Jungle, 1, 0),
                (1, 0, Terrain::Jungle, 1, 0),
                (2, 0, Terrain::Jungle, 1, 1),
            ],
            1,
        );
        let mut p = Player::new(AxialCoord { q: 0, r: 0 }, rng);
        p.hand = vec![Card::explorer()];
        let mut game = GameState::from_parts(map, vec![p], 0);
        game.set_cave_bonuses_for_test(vec![(
            AxialCoord { q: -2, r: 0 },
            vec![BonusToken::DrawCard],
        )]);
        let agent = TurnPlanner::static_distance(0);
        let action = agent.choose_action(&game, rng);
        match action {
            PlayerAction::Move(mv) => {
                assert_eq!(mv.path, vec![crate::data::HexDirection::East]);
            }
            other => panic!("Expected Move East, got {other:?}"),
        }
    }

    #[test]
    fn test_dynamic_planner_handles_untraversable_bottleneck() {
        let rng = &mut rand::rng();
        // S(0,0) -> A(1,0, J1) -> B(2,0, W2) -> Finish(3,0, W1)
        let map = HexMap::from_test_nodes(
            &[
                (0, 0, Terrain::Jungle, 1, 0),
                (1, 0, Terrain::Jungle, 1, 0),
                (2, 0, Terrain::Water, 2, 0),
                (3, 0, Terrain::Water, 1, 1),
            ],
            1,
        );
        let mut p = Player::new(AxialCoord { q: 0, r: 0 }, rng);
        p.hand = vec![Card::explorer()];
        let game = GameState::from_parts(map, vec![p], 0);
        let agent = TurnPlanner::dynamic_cost(Personality::Balanced);
        let action = agent.choose_action(&game, rng);
        assert!(
            matches!(action, PlayerAction::Move(_)),
            "Expected agent to move forward despite W2 bottleneck, got {action:?}"
        );
    }

    #[test]
    fn test_static_planner_reused_across_maps() {
        let rng = &mut rand::rng();
        let agent = TurnPlanner::static_distance(1);
        let g1 = GameState::new(2, "first", rng).unwrap();
        let _ = agent.choose_action(&g1, rng);
        let mut g2 = GameState::new(2, "hard1", rng).unwrap();
        // Move player to a high-index node beyond `first`'s node count.
        let last_idx = g2.map.num_nodes() - 1;
        g2.players[0].position = g2.map.coord_at_idx(last_idx).unwrap();
        let _ = agent.choose_action(&g2, rng);
    }

    #[test]
    fn test_dynamic_scorer_values_draw_pioneer_swamp_and_barriers() {
        let rng = &mut rand::rng();
        let map = HexMap::from_test_nodes(
            &[
                (0, 0, Terrain::Jungle, 1, 0),
                (1, 0, Terrain::Jungle, 1, 0),
                (2, 0, Terrain::Jungle, 2, 1),
                (3, 0, Terrain::Jungle, 1, 2),
            ],
            2,
        );
        let p = Player::new(AxialCoord { q: 0, r: 0 }, rng);
        let mut game = GameState::from_parts(map, vec![p], 0);
        let scorer = DynamicCostScorer {
            bias: PersonalityBias::for_personality(Personality::Balanced),
        };
        let ctx = SearchContext::new(&game, &scorer);
        let base_dists = scorer.compute_dists(&game);
        let base_score =
            scorer.score_game_state(&game, &base_dists, &ctx, false);

        // Buying a Draw(2) card strictly improves the score.
        let mut g_draw = game.clone();
        g_draw.players[0].discard.push(Card {
            movement: [0, 0, 0],
            single_use: false,
            action: Some(CardAction::Draw(2)),
        });
        let draw_dists = scorer.compute_dists(&g_draw);
        assert!(
            scorer.score_game_state(&g_draw, &draw_dists, &ctx, false)
                > base_score
        );

        // Pioneer (J5) scores strictly higher than Trailblazer (J3) on Jungle.
        let mut g_j3 = game.clone();
        g_j3.players[0].discard.push(Card {
            movement: [3, 0, 0],
            single_use: false,
            action: None,
        });
        let mut g_j5 = game.clone();
        g_j5.players[0].discard.push(Card {
            movement: [5, 0, 0],
            single_use: false,
            action: None,
        });
        let d3 = scorer.compute_dists(&g_j3);
        let d5 = scorer.compute_dists(&g_j5);
        assert!(
            scorer.score_game_state(&g_j5, &d5, &ctx, false)
                > scorer.score_game_state(&g_j3, &d3, &ctx, false)
        );

        // Swamp(3) costs strictly more than Swamp(1).
        let tc = TraversalCosts::from_player(game.curr_player(), &scorer.bias);
        assert!(
            tc.cost_for_terrain(Terrain::Swamp, 3)
                > tc.cost_for_terrain(Terrain::Swamp, 1)
        );

        // Adding an unbroken barrier increases computed distance to finish.
        game.barriers.push(Barrier {
            from_board: 0,
            to_board: 1,
            terrain: Terrain::Jungle,
            cost: 2,
            edges: vec![],
        });
        let barrier_dists = scorer.compute_dists(&game);
        assert!(barrier_dists[0] > base_dists[0]);

        // Already on finish hex -> immediately returns FinishTurn.
        game.players[0].position = AxialCoord { q: 3, r: 0 };
        let action = TurnPlanner::dynamic_cost(Personality::Balanced)
            .choose_action(&game, rng);
        assert!(matches!(action, PlayerAction::FinishTurn));
    }

    #[test]
    fn test_immediate_adjacent_cave_visit_and_sprint_mode() {
        let rng = &mut rand::rng();
        let map = HexMap::from_test_nodes(
            &[
                (-1, 0, Terrain::Cave, 99, 0),
                (0, 0, Terrain::Jungle, 1, 0),
                (1, 0, Terrain::Jungle, 1, 0),
                (2, 0, Terrain::Jungle, 1, 1),
            ],
            1,
        );
        let mut p0 = Player::new(AxialCoord { q: 0, r: 0 }, rng);
        p0.hand = vec![Card::explorer(), Card::traveler()];
        let p1 = Player::new(AxialCoord { q: 1, r: 0 }, rng);
        let mut game = GameState::from_parts(map, vec![p0, p1], 0);
        game.set_cave_bonuses_for_test(vec![(
            AxialCoord { q: -1, r: 0 },
            vec![BonusToken::Jungle(2)],
        )]);

        // Adjacent visitable cave -> taken immediately at depth 0.
        let action = TurnPlanner::dynamic_cost(Personality::Balanced)
            .choose_action(&game, rng);
        match action {
            PlayerAction::Move(mv) => {
                assert!(mv.cards.is_empty() && mv.tokens.is_empty());
                assert_eq!(mv.path, vec![crate::data::HexDirection::West]);
            }
            other => panic!("Expected immediate cave visit, got {other:?}"),
        }

        // Opponent at (1,0) is 1 hex from finish -> sprint mode skips buys when deck >= 4.
        assert!(is_sprint(&game, min_opponent_dist(&game)));
        let acts = all_actions(&game, true);
        assert!(!acts.iter().any(|a| matches!(a, PlayerAction::BuyCard(_))));
    }

    #[test]
    fn test_blocker_prefers_chokepoint_ahead_of_opponent() {
        let rng = &mut rand::rng();
        // Two symmetric hexes at equal distance from finish:
        // (1,0) is the ONLY forward exit for opponent at (0,1); (1,-1) is open.
        //   (1,-1) -- (2,-1) -- (3,-1) -- (4,-1) -- (5,-1, fin)
        // (0,0)                             /
        //   (0,1 opp) -- (1,0 choke) -- (2,0) -- (3,0) -- (4,0) -- (5,0, fin)
        let map = HexMap::from_test_nodes(
            &[
                (0, 0, Terrain::Jungle, 1, 0),
                (0, 1, Terrain::Jungle, 1, 0),
                (1, -1, Terrain::Jungle, 1, 0),
                (1, 0, Terrain::Jungle, 1, 0),
                (2, -1, Terrain::Jungle, 1, 0),
                (2, 0, Terrain::Jungle, 1, 0),
                (3, -1, Terrain::Jungle, 1, 0),
                (3, 0, Terrain::Jungle, 1, 0),
                (4, -1, Terrain::Jungle, 1, 0),
                (4, 0, Terrain::Jungle, 1, 0),
                (5, -1, Terrain::Jungle, 1, 1),
                (5, 0, Terrain::Jungle, 1, 1),
            ],
            1,
        );
        // Put opponent at (0, 1) whose only forward neighbor is (1, 0) (East)
        // or (0, 0) (which is equal/higher dist). Wait: (0,1) NE is (1,0) (dist 4)
        // and NW is (0,0) (dist 5). So (1,0) is a 1-hex choke point for opp!
        let mut p0 = Player::new(AxialCoord { q: 0, r: 0 }, rng);
        p0.hand = vec![Card::explorer()];
        let p1 = Player::new(AxialCoord { q: 0, r: 1 }, rng);
        let game = GameState::from_parts(map, vec![p0, p1], 0);
        let blocker = TurnPlanner::dynamic_cost(Personality::Blocker);
        match blocker.choose_action(&game, rng) {
            PlayerAction::Move(mv) => {
                // East moves (0,0) -> (1,0) (the choke point blocking opp).
                assert_eq!(mv.path, vec![crate::data::HexDirection::East]);
            }
            other => panic!(
                "Expected Blocker to plug choke point East, got {other:?}"
            ),
        }
    }

    #[test]
    fn test_spelunker_prefers_cave_adjacent_hex() {
        let rng = &mut rand::rng();
        // Symmetric paths: NorthEast (1,-1) is adjacent to Cave(1,-2), East (1,0) is not.
        let map = HexMap::from_test_nodes(
            &[
                (0, 0, Terrain::Jungle, 1, 0),
                (1, -2, Terrain::Cave, 99, 0),
                (1, -1, Terrain::Jungle, 1, 0),
                (1, 0, Terrain::Jungle, 1, 0),
                (2, -1, Terrain::Jungle, 1, 0),
                (2, 0, Terrain::Jungle, 1, 0),
                (3, -1, Terrain::Jungle, 1, 0),
                (3, 0, Terrain::Jungle, 1, 0),
                (4, -1, Terrain::Jungle, 1, 0),
                (4, 0, Terrain::Jungle, 1, 0),
                (5, -1, Terrain::Jungle, 1, 1),
                (5, 0, Terrain::Jungle, 1, 1),
            ],
            1,
        );
        let mut p0 = Player::new(AxialCoord { q: 0, r: 0 }, rng);
        p0.hand = vec![Card::explorer()];
        let mut game = GameState::from_parts(map, vec![p0], 0);
        game.set_cave_bonuses_for_test(vec![(
            AxialCoord { q: 1, r: -2 },
            vec![BonusToken::Jungle(1)],
        )]);
        let spelunker = TurnPlanner::dynamic_cost(Personality::Spelunker);
        match spelunker.choose_action(&game, rng) {
            PlayerAction::Move(mv) => {
                assert_eq!(mv.path, vec![crate::data::HexDirection::NorthEast]);
            }
            other => panic!(
                "Expected Spelunker to move NorthEast toward cave, got {other:?}"
            ),
        }
    }

    #[test]
    fn test_banker_holds_early_gold_and_trasher_prefers_village() {
        let rng = &mut rand::rng();
        // Banker holds starter D1 (Traveler) in round 0 when no move/buy is taken.
        let mut game = GameState::new(2, "easy1", rng).unwrap();
        game.players[0].hand = vec![Card::traveler()];
        game.players[0].can_buy = false;
        assert!(matches!(
            end_of_turn_action(&game, true),
            PlayerAction::FinishTurn
        ));
        assert!(matches!(
            end_of_turn_action(&game, false),
            PlayerAction::Discard(_)
        ));

        // Trasher scores a Village path lower cost than Balanced does.
        let bal = DynamicCostScorer {
            bias: PersonalityBias::for_personality(Personality::Balanced),
        };
        let trash = DynamicCostScorer {
            bias: PersonalityBias::for_personality(Personality::Trasher),
        };
        let tc_bal = TraversalCosts::from_player(game.curr_player(), &bal.bias);
        let tc_trash =
            TraversalCosts::from_player(game.curr_player(), &trash.bias);
        assert!(
            tc_trash.cost_for_terrain(Terrain::Village, 1)
                < tc_bal.cost_for_terrain(Terrain::Village, 1)
        );
    }

    #[test]
    fn test_post_move_canonical_order_moves_before_trash_and_allows_trash_before_buy()
     {
        let rng = &mut rand::rng();
        // Linear Jungle track so moving with J1 always advances toward finish.
        let map = HexMap::from_test_nodes(
            &[
                (0, 0, Terrain::Jungle, 1, 0),
                (1, 0, Terrain::Jungle, 1, 0),
                (2, 0, Terrain::Jungle, 1, 0),
                (3, 0, Terrain::Jungle, 1, 1),
            ],
            1,
        );
        let mut p0 = Player::new(AxialCoord { q: 0, r: 0 }, rng);
        p0.trashes = 1;
        p0.can_buy = false;
        p0.hand = vec![Card::explorer(), Card::traveler()];
        p0.discard = vec![Card::sailor(), Card::traveler(), Card::explorer()];
        let game = GameState::from_parts(map, vec![p0], 0);
        let planner = TurnPlanner::dynamic_cost(Personality::Trasher);
        // Canonical order: Move happens before Trash.
        assert!(matches!(
            planner.choose_action(&game, rng),
            PlayerAction::Move(_)
        ));
    }
}
