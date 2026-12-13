use rand::RngCore;
use std::cell::RefCell;

use crate::agent::common::*;
use crate::cards::{Card, CardAction};
use crate::data::{AxialCoord, BonusToken, Node, Terrain};
use crate::game::{DrawAction, GameState, PlayerAction};
use crate::player::Player;

type MapCacheKey = (usize, u8, Option<AxialCoord>, Option<AxialCoord>);

fn map_cache_key(game: &GameState) -> MapCacheKey {
    let n = game.map.num_nodes();
    (
        n,
        game.map.finish_idx,
        game.map.coord_at_idx(0),
        n.checked_sub(1).and_then(|i| game.map.coord_at_idx(i)),
    )
}

trait GameScorer {
    fn score_game_state(&self, game: &GameState) -> f64;
}

pub(super) struct StaticDistanceTurnPlanner {
    // Score single-hex distances as node.cost^cost_exponent.
    pub cost_exponent: i32,
    dists: RefCell<Option<(MapCacheKey, Vec<f64>)>>,
}
impl StaticDistanceTurnPlanner {
    pub(super) fn new(cost_exponent: i32) -> Self {
        Self {
            cost_exponent,
            dists: RefCell::new(None),
        }
    }
    fn dist_to_finish(&self, game: &GameState, node_idx: usize) -> f64 {
        let key = map_cache_key(game);
        let mut cache = self.dists.borrow_mut();
        let needs_init = cache
            .as_ref()
            .is_none_or(|(cached_key, _)| *cached_key != key);
        if needs_init {
            let computed = if self.cost_exponent == 0 {
                game.graph.dists.iter().map(|&d| d as f64).collect()
            } else {
                game.graph.distances_to_finish(&game.map, 0, |node: &Node| {
                    (node.cost as f64).powi(self.cost_exponent)
                })
            };
            *cache = Some((key, computed));
        }
        cache.as_ref().unwrap().1[node_idx]
    }
}
impl Agent for StaticDistanceTurnPlanner {
    fn choose_action(
        &self,
        game: &GameState,
        rng: &mut dyn RngCore,
    ) -> PlayerAction {
        let (best, num_sims) = find_best_action(self, game, rng, 0);
        if num_sims >= 10000 {
            println!("Sims = {num_sims}\t Score = {}", best.score);
        }
        best.action
    }
}
impl GameScorer for StaticDistanceTurnPlanner {
    fn score_game_state(&self, game: &GameState) -> f64 {
        let me = game.curr_player();
        let my_idx = game.map.node_idx(me.position).unwrap();
        let dist_to_finish = self.dist_to_finish(game, my_idx);
        let num_tokens = me.tokens.len();
        let num_barriers = me.broken_barriers.len();
        let card_value = score_player_cards(me);
        // TODO: better scoring function
        card_value
            + (num_tokens as f64) * 10.0
            + (num_barriers as f64) * 100.0
            + dist_to_finish * -1000.0
    }
}

fn score_player_cards(player: &Player) -> f64 {
    let mut score = 0.0;
    for (card, count) in player.all_cards() {
        score += score_card(card) * (count as f64);
    }
    score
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

#[derive(Default)]
pub(super) struct DynamicCostTurnPlanner {}
impl Agent for DynamicCostTurnPlanner {
    fn choose_action(
        &self,
        game: &GameState,
        rng: &mut dyn RngCore,
    ) -> PlayerAction {
        let (best, num_sims) = find_best_action(self, game, rng, 0);
        if num_sims >= 10000 {
            println!("Sims = {num_sims}\t Score = {}", best.score);
        }
        best.action
    }
}
impl GameScorer for DynamicCostTurnPlanner {
    fn score_game_state(&self, game: &GameState) -> f64 {
        let me = game.curr_player();
        let my_idx = game.map.node_idx(me.position).unwrap();
        let my_board_idx = game.map.node_at_idx(my_idx).unwrap().board_idx;
        let my_cards = me.all_cards();
        let dists = game.graph.distances_to_finish(
            &game.map,
            my_board_idx,
            |node: &Node| 1.0 - traversability(node, &my_cards).max(1e-3).ln(),
        );
        let num_tokens = me.tokens.len();
        let num_barriers = me.broken_barriers.len();
        // No need to score cards here since traversability already factors them in.
        (num_tokens as f64) * 10.0
            + (num_barriers as f64) * 100.0
            + dists[my_idx] * -1000.0
    }
}

// Compute the likelihood of being able to traverse this node,
// given the player's cards.
fn traversability(node: &Node, player_cards: &[(&Card, usize)]) -> f64 {
    let mut num_can_traverse = 0;
    let mut total_cards = 0;
    for &(card, count) in player_cards {
        match card.action {
            None => {
                if can_traverse(node, card) {
                    num_can_traverse += count;
                }
                total_cards += count;
            }
            Some(CardAction::FreeMove) => {
                // Free move cards can always traverse.
                num_can_traverse += count;
                total_cards += count;
            }
            Some(_) => {
                // Other actions don't help with movement, but we can make them
                // valuable to the agent by excluding them from the total.
            }
        }
    }
    num_can_traverse as f64 / (total_cards as f64).max(1.0)
}

fn can_traverse(node: &Node, card: &Card) -> bool {
    match node.terrain {
        Terrain::Invalid | Terrain::Cave => false,
        Terrain::Swamp | Terrain::Village => true,
        Terrain::Jungle => card.movement[0] >= node.cost,
        Terrain::Desert => card.movement[1] >= node.cost,
        Terrain::Water => card.movement[2] >= node.cost,
    }
}

struct ActionScore {
    action: PlayerAction,
    score: f64,
}
const MAX_DEPTH: usize = 5;
fn find_best_action(
    agent: &impl GameScorer,
    game: &GameState,
    rng: &mut dyn RngCore,
    depth: usize,
) -> (ActionScore, usize) {
    // Hack: to avoid the possibility of an infinite loop of drawing cards,
    // only consider buy/move/trash actions if no draw actions are possible.
    // This also means the agent can't cheat by looking ahead in the deck.
    // Only apply at depth == 0 so recursive cave visits don't return score 0.0.
    if depth == 0
        && let Some(draw) = valid_draw_actions(game).into_iter().next()
    {
        let action = PlayerAction::Draw(draw);
        return (ActionScore { action, score: 0.0 }, 0);
    }

    let num_cards = game.curr_player().hand.len();
    let mut best = ActionScore {
        action: if num_cards == 0 {
            PlayerAction::FinishTurn
        } else {
            PlayerAction::Discard((0..num_cards).collect())
        },
        score: agent.score_game_state(game),
    };
    if depth >= MAX_DEPTH {
        return (best, 0);
    }

    let mut num_sims = 0;
    for action in all_actions(game) {
        let mut simulated_game = game.clone();
        if let Err(e) = simulated_game.process_action(&action, rng) {
            let p = simulated_game.curr_player();
            panic!(
                "Simulation failed: {e}\n for move: {action:?}\n hand={:?}\n tokens={:?}",
                p.hand, p.tokens
            );
        }
        // Prevent peeking/cheating with hidden cave bonus tokens during lookahead:
        // keep the token count (+1) for scoring, but make the token inert inside search.
        if let PlayerAction::Move(mv) = &action
            && mv.cards.is_empty()
            && mv.tokens.is_empty()
            && let Some(tok) = simulated_game.players
                [simulated_game.curr_player_idx]
                .tokens
                .last_mut()
        {
            *tok = BonusToken::TrashCard;
        }
        num_sims += 1;
        // Otherwise, recurse.
        let (res, ct) =
            find_best_action(agent, &simulated_game, rng, depth + 1);
        num_sims += ct;
        if res.score > best.score {
            best = ActionScore {
                action,
                score: res.score,
            };
        }
    }
    // Special case: if we'd simply discard 2+ cards, try using ReplaceHand.
    // We don't simulate this because it would "cheat" by looking at the deck.
    if num_cards > 1
        && matches!(best.action, PlayerAction::Discard(_))
        && let Some(idx) = game
            .curr_player()
            .tokens
            .iter()
            .position(|t| matches!(t, BonusToken::ReplaceHand))
    {
        best.action = PlayerAction::Draw(DrawAction {
            card: None,
            token: Some(idx),
        });
    }
    (best, num_sims)
}

// Get all valid actions for the current player, excluding draw-card actions.
fn all_actions(game: &GameState) -> Vec<PlayerAction> {
    let mut actions = Vec::new();
    for mv in valid_move_actions(game) {
        actions.push(PlayerAction::Move(mv));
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

    #[test]
    fn test_choose_action() {
        let rng = &mut rand::rng();
        let game = GameState::new(2, "first", rng).unwrap();
        let agent = StaticDistanceTurnPlanner::new(0);
        let action = agent.choose_action(&game, rng);
        println!("Chosen action: {:?}", action);
    }

    #[test]
    fn test_cave_draw_token_does_not_produce_zero_score() {
        use crate::data::{AxialCoord, HexMap};
        let rng = &mut rand::rng();
        // Cave(-2,0) - W(-1,0) - S(0,0) - E(1,0) - E2(2,0) - Finish(3,0)
        // Player at S(0,0) has one Explorer (J1). Moving West toward Cave
        // shouldn't beat moving East toward Finish, even if Cave holds DrawCard.
        let j1 = serde_json::to_string(&Node {
            terrain: Terrain::Jungle,
            cost: 1,
            board_idx: 0,
        })
        .unwrap();
        let fin = serde_json::to_string(&Node {
            terrain: Terrain::Jungle,
            cost: 1,
            board_idx: 1,
        })
        .unwrap();
        // Put Cave directly adjacent to S at (-1, 0) and Finish at (2, 0).
        // Give player 1 Explorer (J1): visiting Cave + moving East is better than
        // JUST visiting Cave without moving East! Wait: with score=0.0, visiting
        // Cave immediately returns score=0.0 WITHOUT moving East, so let's make
        // Cave at (-2, 0), West at (-1, 0) J1, S at (0, 0) J1, East at (1, 0) J1,
        // Finish at (2, 0) J1, and give player J1. Moving West lets depth=1 visit
        // Cave (depth=2 -> DrawCard -> score=0.0!), beating moving East (-1000)!
        let cave = serde_json::to_string(&Node {
            terrain: Terrain::Cave,
            cost: 99,
            board_idx: 0,
        })
        .unwrap();
        let map: HexMap = serde_json::from_str(&format!(
            r#"{{"qs":[-2,-1,0,1,2],"rs":[0,0,0,0,0],"nodes":[{cave},{j1},{j1},{j1},{fin}],"finish_idx":1}}"#
        ))
        .unwrap();
        let mut p = Player::new(AxialCoord { q: 0, r: 0 }, rng);
        p.hand = vec![Card::explorer()];
        let mut game = GameState::from_parts(map, vec![p], 0);
        game.set_cave_bonuses_for_test(vec![(
            AxialCoord { q: -2, r: 0 },
            vec![BonusToken::DrawCard],
        )]);
        let agent = StaticDistanceTurnPlanner::new(0);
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
        use crate::data::{AxialCoord, HexMap};
        let rng = &mut rand::rng();
        let j1 = serde_json::to_string(&Node {
            terrain: Terrain::Jungle,
            cost: 1,
            board_idx: 0,
        })
        .unwrap();
        let w2 = serde_json::to_string(&Node {
            terrain: Terrain::Water,
            cost: 2,
            board_idx: 0,
        })
        .unwrap();
        let fin = serde_json::to_string(&Node {
            terrain: Terrain::Water,
            cost: 1,
            board_idx: 1,
        })
        .unwrap();
        // S(0,0) -> A(1,0, J1) -> B(2,0, W2) -> Finish(3,0, W1)
        let map: HexMap = serde_json::from_str(&format!(
            r#"{{"qs":[0,1,2,3],"rs":[0,0,0,0],"nodes":[{j1},{j1},{w2},{fin}],"finish_idx":1}}"#
        ))
        .unwrap();
        let mut p = Player::new(AxialCoord { q: 0, r: 0 }, rng);
        p.hand = vec![Card::explorer()];
        let game = GameState::from_parts(map, vec![p], 0);
        let agent = DynamicCostTurnPlanner::default();
        let action = agent.choose_action(&game, rng);
        assert!(
            matches!(action, PlayerAction::Move(_)),
            "Expected agent to move forward despite W2 bottleneck, got {action:?}"
        );
    }

    #[test]
    fn test_static_planner_reused_across_maps() {
        let rng = &mut rand::rng();
        let agent = StaticDistanceTurnPlanner::new(1);
        let g1 = GameState::new(2, "first", rng).unwrap();
        let _ = agent.choose_action(&g1, rng);
        let mut g2 = GameState::new(2, "hard1", rng).unwrap();
        // Move player to a high-index node beyond `first`'s node count.
        let last_idx = g2.map.num_nodes() - 1;
        g2.players[0].position = g2.map.coord_at_idx(last_idx).unwrap();
        let _ = agent.choose_action(&g2, rng);
    }
}
