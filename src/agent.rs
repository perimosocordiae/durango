mod common;
mod greedy;
mod random;
mod turn_planner;

use blau_api::AiLevel;

pub use crate::agent::common::Agent;
pub use crate::agent::turn_planner::Personality;

/// Difficulty tiers mapped by `create_agent`, ordered by round-robin self-play
/// strength: Greedy < Banker < Trasher < Balanced < Blocker < Spelunker < Racer.
const API_TIERS: [usize; 7] = [1, 3, 4, 5, 6, 7, 8];

pub fn create_agent(level: AiLevel) -> Box<dyn Agent + Send> {
    create_agent_by_index(API_TIERS[level.to_index(API_TIERS.len())])
}

pub fn create_personality_agent(
    personality: Personality,
) -> Box<dyn Agent + Send> {
    Box::new(turn_planner::TurnPlanner::dynamic_cost(personality))
}

pub fn create_agent_by_index(difficulty: usize) -> Box<dyn Agent + Send> {
    match difficulty {
        // Random (valid) actions.
        0 => Box::<random::RandomAgent>::default(),
        // Very simple greedy heuristics.
        1 => Box::<greedy::GreedyAgent>::default(),
        // Static distance turn planner baseline.
        2 => Box::new(turn_planner::TurnPlanner::static_distance(2)),
        // Dynamic terrain planners with distinct personalities (ranked weakest -> strongest).
        3 => create_personality_agent(Personality::Banker),
        4 => create_personality_agent(Personality::Trasher),
        5 => create_personality_agent(Personality::Balanced),
        6 => create_personality_agent(Personality::Blocker),
        7 => create_personality_agent(Personality::Spelunker),
        _ => create_personality_agent(Personality::Racer),
    }
}
