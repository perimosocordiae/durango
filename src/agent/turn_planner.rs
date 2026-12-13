use rand::RngCore;
use std::collections::HashMap;

use crate::agent::common::*;
use crate::cards::{Card, CardAction};
use crate::data::{AxialCoord, BonusToken, Node, Terrain};
use crate::game::{DrawAction, GameState, PlayerAction};
use crate::player::Player;

trait GameScorer {
    fn compute_dists(&self, game: &GameState) -> Vec<f64>;
    fn score_game_state(&self, game: &GameState, dists: &[f64]) -> f64;
    fn needs_dist_update(
        &self,
        action: &PlayerAction,
        prev_num_cards: usize,
        next_num_cards: usize,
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

    fn score_game_state(&self, game: &GameState, dists: &[f64]) -> f64 {
        base_score(game, dists) + score_player_cards(game.curr_player())
    }

    fn needs_dist_update(
        &self,
        _action: &PlayerAction,
        _prev_num_cards: usize,
        _next_num_cards: usize,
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

/// Precomputed per-(terrain, cost) traversal weights for a player's deck.
struct TraversalCosts {
    // [jungle, desert, water][cost 0..=4]
    movement: [[f64; 5]; 3],
    swamp_village: f64,
    impassable: f64,
}

impl TraversalCosts {
    fn from_player(player: &Player) -> Self {
        let mut counts = [[0usize; 5]; 3];
        let mut total_cards = 0usize;
        for card in player.cards_iter() {
            match card.action {
                None => {
                    total_cards += 1;
                    for (t, &mv) in card.movement.iter().enumerate() {
                        let max_c = (mv as usize).min(4);
                        for cell in &mut counts[t][1..=max_c] {
                            *cell += 1;
                        }
                    }
                }
                Some(CardAction::FreeMove) => {
                    total_cards += 1;
                    for row in &mut counts {
                        for cell in &mut row[1..] {
                            *cell += 1;
                        }
                    }
                }
                Some(_) => {
                    // Other actions don't help with movement, so excluding them
                    // from total_cards keeps them valuable to the planner.
                }
            }
        }
        let denom = (total_cards as f64).max(1.0);
        let weight = |num: usize| 1.0 - (num as f64 / denom).max(1e-3).ln();
        let impassable = weight(0);
        let mut movement = [[impassable; 5]; 3];
        for t in 0..3 {
            movement[t][0] = weight(total_cards);
            for c in 1..=4 {
                movement[t][c] = weight(counts[t][c]);
            }
        }
        Self {
            movement,
            swamp_village: weight(total_cards),
            impassable,
        }
    }

    fn cost_for(&self, node: &Node) -> f64 {
        if let Some(t) = node.terrain.move_index() {
            return self.movement[t]
                .get(node.cost as usize)
                .copied()
                .unwrap_or(self.impassable);
        }
        match node.terrain {
            Terrain::Swamp | Terrain::Village => self.swamp_village,
            _ => self.impassable,
        }
    }
}

pub(super) struct DynamicCostScorer;

impl GameScorer for DynamicCostScorer {
    fn compute_dists(&self, game: &GameState) -> Vec<f64> {
        let costs = TraversalCosts::from_player(game.curr_player());
        game.graph.distances_to_finish(&game.map, 0, |node: &Node| {
            costs.cost_for(node)
        })
    }

    fn score_game_state(&self, game: &GameState, dists: &[f64]) -> f64 {
        // No need to score cards here since traversability already factors them in.
        base_score(game, dists)
    }

    fn needs_dist_update(
        &self,
        action: &PlayerAction,
        prev_num_cards: usize,
        next_num_cards: usize,
    ) -> bool {
        matches!(action, PlayerAction::BuyCard(_) | PlayerAction::Trash(_))
            || prev_num_cards != next_num_cards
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

struct SearchContext {
    initial_played_len: usize,
    initial_discard_len: usize,
    memo: HashMap<TurnStateKey, (usize, f64)>,
}

impl SearchContext {
    fn new(game: &GameState) -> Self {
        let me = game.curr_player();
        Self {
            initial_played_len: me.played.len(),
            initial_discard_len: me.discard.len(),
            memo: HashMap::new(),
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
        let barriers_mask = game.barriers.iter().fold(0u64, |mask, b| {
            if b.from_board < 64 {
                mask | (1u64 << b.from_board)
            } else {
                mask
            }
        });
        TurnStateKey {
            position: me.position,
            hand,
            new_played,
            new_discard,
            tokens,
            visited_caves,
            barriers_mask,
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
    prev_num_cards: usize,
    next_depth: usize,
    ctx: &mut SearchContext,
) -> f64 {
    let simulated_game = simulate_action(game, action);
    let next_num_cards = simulated_game.curr_player().num_cards();
    if scorer.needs_dist_update(action, prev_num_cards, next_num_cards) {
        let next_dists = scorer.compute_dists(&simulated_game);
        find_best_score(scorer, &simulated_game, &next_dists, next_depth, ctx)
    } else {
        find_best_score(scorer, &simulated_game, dists, next_depth, ctx)
    }
}

fn choose_best_action(
    scorer: &impl GameScorer,
    game: &GameState,
) -> PlayerAction {
    // Hack: to avoid the possibility of an infinite loop of drawing cards,
    // only consider buy/move/trash actions if no draw actions are possible.
    // This also means the agent can't cheat by looking ahead in the deck.
    if let Some(draw) = valid_draw_actions(game).into_iter().next() {
        return PlayerAction::Draw(draw);
    }

    let dists = scorer.compute_dists(game);
    let num_cards = game.curr_player().hand.len();
    let prev_num_cards = game.curr_player().num_cards();
    let mut best_action = if num_cards == 0 {
        PlayerAction::FinishTurn
    } else {
        PlayerAction::Discard((0..num_cards).collect())
    };
    let mut best_score = scorer.score_game_state(game, &dists);

    let mut ctx = SearchContext::new(game);
    for action in all_actions(game) {
        let score = evaluate_action(
            scorer,
            game,
            &dists,
            &action,
            prev_num_cards,
            1,
            &mut ctx,
        );
        if score > best_score {
            best_score = score;
            best_action = action;
        }
    }
    // Special case: if we'd simply discard 2+ cards, try using ReplaceHand.
    // We don't simulate this because it would "cheat" by looking at the deck.
    if num_cards > 1
        && matches!(best_action, PlayerAction::Discard(_))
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
    if depth >= MAX_DEPTH {
        return scorer.score_game_state(game, dists);
    }

    let key = ctx.state_key(game);
    if let Some(&(prev_depth, prev_score)) = ctx.memo.get(&key)
        && prev_depth <= depth
    {
        return prev_score;
    }

    let mut best_score = scorer.score_game_state(game, dists);
    let prev_num_cards = game.curr_player().num_cards();
    for action in all_actions(game) {
        let score = evaluate_action(
            scorer,
            game,
            dists,
            &action,
            prev_num_cards,
            depth + 1,
            ctx,
        );
        if score > best_score {
            best_score = score;
        }
    }
    ctx.memo.insert(key, (depth, best_score));
    best_score
}

// Get all valid actions for the current player, excluding draw-card actions.
fn all_actions(game: &GameState) -> Vec<PlayerAction> {
    let mut actions = Vec::new();
    for cand in all_move_candidates(game, true) {
        actions.push(PlayerAction::Move(cand.action));
    }
    for buy in valid_buy_actions(game) {
        actions.push(PlayerAction::BuyCard(buy));
    }
    let me = game.curr_player();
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
}
