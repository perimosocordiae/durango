mod common;
mod greedy;
mod random;
mod turn_planner;

use blau_api::AiLevel;

pub use crate::agent::common::Agent;

pub fn create_agent(level: AiLevel) -> Box<dyn Agent + Send> {
    // Map API difficulty onto the 5 non-random agents (levels 1..=5).
    create_agent_by_index(1 + level.to_index(5))
}

pub fn create_agent_by_index(difficulty: usize) -> Box<dyn Agent + Send> {
    match difficulty {
        // Random (valid) actions.
        0 => Box::<random::RandomAgent>::default(),
        // Very simple heuristics.
        1 => Box::<greedy::GreedyAgent>::default(),
        // Plans out all moves in a single turn.
        2 => Box::new(turn_planner::StaticDistanceTurnPlanner::new(0)),
        3 => Box::new(turn_planner::StaticDistanceTurnPlanner::new(1)),
        4 => Box::new(turn_planner::StaticDistanceTurnPlanner::new(2)),
        // Considers upcoming terrain when planning.
        _ => Box::<turn_planner::DynamicCostTurnPlanner>::default(),
    }
}
