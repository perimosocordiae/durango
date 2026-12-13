use rand::RngCore;
use std::collections::HashMap;
use std::rc::Rc;

use crate::agent::common::*;
use crate::cards::{Card, CardAction};
use crate::data::{AxialCoord, Barrier, BonusToken, Node, Terrain};
use crate::game::{DrawAction, GameState, MoveAction, PlayerAction};
use crate::player::Player;

trait GameScorer {
    fn compute_dists(&self, game: &GameState) -> Vec<f64>;
    fn score_game_state(
        &self,
        game: &GameState,
        dists: &[f64],
        terrains: [bool; 3],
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
}

pub(super) struct TurnPlanner<S>(S);

impl TurnPlanner<StaticDistanceScorer> {
    pub(super) fn static_distance(cost_exponent: i32) -> Self {
        Self(StaticDistanceScorer { cost_exponent })
    }
}

impl TurnPlanner<DynamicCostScorer> {
    pub(super) fn dynamic_cost() -> Self {
        Self(DynamicCostScorer)
    }
}

impl<S: GameScorer> Agent for TurnPlanner<S> {
    fn choose_action(
        &self,
        game: &GameState,
        _rng: &mut dyn RngCore,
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
        _terrains: [bool; 3],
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
    fn from_player(player: &Player) -> Self {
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
                    future_trashes += w * (n as f64);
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
        let excess_cards = (num_cards.saturating_sub(5)) as f64;
        let thinning = future_trashes.min(excess_cards * 0.5);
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
        let village_per_card = if num_cards > 6 { 0.9 } else { 1.4 };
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

fn hand_carryover_score(player: &Player, terrains: [bool; 3]) -> f64 {
    const MAX_KEEP: usize = 2;
    let mut top = [0.0f64; MAX_KEEP];
    for c in &player.hand {
        let max_useful = (0..3)
            .filter(|&t| terrains[t])
            .map(|t| c.movement[t])
            .max()
            .unwrap_or(0);
        let v = match c.action {
            Some(CardAction::FreeMove) => 250.0,
            // Don't credit FreeBuy/Draw carryover so they are played promptly.
            Some(_) => 0.0,
            None if c.single_use && max_useful >= 3 => {
                260.0 * (max_useful as f64)
            }
            None if max_useful >= 2 => 50.0 * (max_useful.min(5) as f64),
            None => 0.0,
        };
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

pub(super) struct DynamicCostScorer;

impl GameScorer for DynamicCostScorer {
    fn compute_dists(&self, game: &GameState) -> Vec<f64> {
        let costs = TraversalCosts::from_player(game.curr_player());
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
        terrains: [bool; 3],
        sprint: bool,
    ) -> f64 {
        let me = game.curr_player();
        if game.map.is_finish(me.position) {
            return 100_000.0 + (me.broken_barriers.len() as f64) * 1000.0;
        }
        let my_idx = game.map.node_idx(me.position).unwrap();
        let hoard_mult = if sprint { 0.1 } else { 1.0 };

        let tokens_val: f64 =
            me.tokens.iter().map(|&t| token_score(t)).sum::<f64>() * hoard_mult;
        let hand_val = hand_carryover_score(me, terrains) * hoard_mult;
        tokens_val
            + hand_val
            + (me.broken_barriers.len() as f64) * 100.0
            + dists[my_idx] * -1000.0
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
    memo: HashMap<TurnStateKey, (usize, f64)>,
    dists_cache: HashMap<DistsKey, Rc<Vec<f64>>>,
}

impl SearchContext {
    fn new(game: &GameState) -> Self {
        let me = game.curr_player();
        Self {
            initial_played_len: me.played.len(),
            initial_discard_len: me.discard.len(),
            terrains: remaining_terrains(game),
            min_opp_dist: min_opponent_dist(game),
            memo: HashMap::new(),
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
    let bought_card = matches!(action, PlayerAction::BuyCard(_));

    if scorer.needs_dist_update(
        action,
        prev_num_cards,
        next_num_cards,
        prev_barriers,
        next_barriers,
    ) {
        let dkey = ctx.dists_key(&simulated_game);
        let next_dists =
            Rc::clone(ctx.dists_cache.entry(dkey).or_insert_with(|| {
                Rc::new(scorer.compute_dists(&simulated_game))
            }));
        if bought_card {
            // Canonical ordering: buying a card adds it to discard, so any
            // Move actions can happen before BuyCard. Only score (or allow
            // follow-up BuyCard/Trash) after a buy.
            find_best_post_buy_score(
                scorer,
                &simulated_game,
                &next_dists,
                next_depth,
                ctx,
            )
        } else {
            find_best_score(
                scorer,
                &simulated_game,
                &next_dists,
                next_depth,
                ctx,
            )
        }
    } else if bought_card {
        find_best_post_buy_score(
            scorer,
            &simulated_game,
            dists,
            next_depth,
            ctx,
        )
    } else {
        find_best_score(scorer, &simulated_game, dists, next_depth, ctx)
    }
}

fn find_best_post_buy_score<S: GameScorer>(
    scorer: &S,
    game: &GameState,
    dists: &[f64],
    depth: usize,
    ctx: &mut SearchContext,
) -> f64 {
    let sprint = is_sprint(game, ctx.min_opp_dist);
    let mut best_score =
        scorer.score_game_state(game, dists, ctx.terrains, sprint);
    if depth >= MAX_DEPTH {
        return best_score;
    }
    // After a buy (e.g. FreeBuy), still allow another buy or trash, but skip
    // movement since any Move can canonically happen before BuyCard.
    if !(sprint && game.curr_player().deck_size() >= 4) {
        for buy in valid_buy_actions(game) {
            let action = PlayerAction::BuyCard(buy);
            let score =
                evaluate_action(scorer, game, dists, &action, depth + 1, ctx);
            if score > best_score {
                best_score = score;
            }
        }
    }
    for i in safe_trash_indices(game.curr_player()) {
        let action = PlayerAction::Trash(vec![i]);
        let score =
            evaluate_action(scorer, game, dists, &action, depth + 1, ctx);
        if score > best_score {
            best_score = score;
        }
    }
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
    let mut ctx = SearchContext::new(game);
    let sprint = is_sprint(game, ctx.min_opp_dist);
    let mut best_action = end_of_turn_action(game);
    let mut best_score =
        scorer.score_game_state(game, &dists, ctx.terrains, sprint);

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
        return scorer.score_game_state(game, dists, ctx.terrains, sprint);
    }

    let key = ctx.state_key(game);
    if let Some(&(prev_depth, prev_score)) = ctx.memo.get(&key)
        && prev_depth <= depth
    {
        return prev_score;
    }

    let mut best_score =
        scorer.score_game_state(game, dists, ctx.terrains, sprint);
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
    for i in safe_trash_indices(me) {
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
        let agent = TurnPlanner::dynamic_cost();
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
        let scorer = DynamicCostScorer;
        let base_dists = scorer.compute_dists(&game);
        let base_score =
            scorer.score_game_state(&game, &base_dists, [true; 3], false);

        // Buying a Draw(2) card strictly improves the score.
        let mut g_draw = game.clone();
        g_draw.players[0].discard.push(Card {
            movement: [0, 0, 0],
            single_use: false,
            action: Some(CardAction::Draw(2)),
        });
        let draw_dists = scorer.compute_dists(&g_draw);
        assert!(
            scorer.score_game_state(&g_draw, &draw_dists, [true; 3], false)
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
            scorer.score_game_state(&g_j5, &d5, [true; 3], false)
                > scorer.score_game_state(&g_j3, &d3, [true; 3], false)
        );

        // Swamp(3) costs strictly more than Swamp(1).
        let tc = TraversalCosts::from_player(game.curr_player());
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
        let action = TurnPlanner::dynamic_cost().choose_action(&game, rng);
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
        let action = TurnPlanner::dynamic_cost().choose_action(&game, rng);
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
}
