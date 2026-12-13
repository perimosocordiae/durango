use std::ops::RangeInclusive;

use blau_api::{GameAPI, PlayerInfo, Result};
use serde::{Deserialize, Serialize};

use crate::{
    agent::{Agent, create_agent},
    cards::{BuyableCard, Card},
    data::{AxialCoord, Barrier, BonusToken, BrokenBarrier, HexMap},
    game::{ActionOutcome, GameState, PlayerAction},
    player::Player,
};

/// Parameters for game initialization.
#[derive(Deserialize)]
struct GameParams {
    // Named layout to use, e.g. "easy1"
    named_layout: String,
}

/// A view of another player's public information.
#[derive(Serialize)]
pub struct PublicPlayerInfo<'a> {
    player_idx: usize,
    position: AxialCoord,
    hand: &'a [Card],
    played: &'a [Card],
    deck_size: usize,
    discard_size: usize,
    tokens: &'a [BonusToken],
    broken_barriers: &'a [BrokenBarrier],
}

/// A view of my player's visible information.
#[derive(Serialize)]
pub struct MyPlayer<'a> {
    // Public info.
    #[serde(flatten)]
    info: PublicPlayerInfo<'a>,
    // Private info for my eyes only.
    trashes: usize,
    can_buy: bool,
}

/// A view of the game state for a specific player.
#[derive(Serialize)]
pub struct PlayerView<'a> {
    map: &'a HexMap,
    barriers: &'a [Barrier],
    my_player: MyPlayer<'a>,
    other_players: Vec<PublicPlayerInfo<'a>>,
    bonuses: Vec<(&'a AxialCoord, usize)>,
    shop: &'a [BuyableCard],
    storage: &'a [BuyableCard],
    round_idx: usize,
    curr_player_idx: usize,
    winner: Option<usize>,
}

#[derive(Serialize, Deserialize)]
struct FinalPlayerInfo {
    position: AxialCoord,
    card_counts: Vec<BuyableCard>,
    tokens: Vec<BonusToken>,
    broken_barriers: Vec<BrokenBarrier>,
}

/// Final data to store for viewing completed games.
#[derive(Serialize, Deserialize)]
struct FinalState {
    map: HexMap,
    players: Vec<FinalPlayerInfo>,
    scores: Vec<i32>,
    round_idx: usize,
    named_layout: String,
    // For each player: sequence of (round_idx, q, r)
    history: Vec<Vec<(usize, i32, i32)>>,
}

pub struct DurangoAPI {
    // Current game state
    state: GameState,
    // Player IDs in the same order as agents
    player_ids: Vec<String>,
    // None if human player
    agents: Vec<Option<Box<dyn Agent + Send>>>,
    // For each player: sequence of (round_idx, q, r)
    history: Vec<Vec<(usize, i32, i32)>>,
    // Indicates if the game is over
    game_over: bool,
    // Named layout used to define the map
    named_layout: String,
}

impl DurangoAPI {
    fn view(&self, player_idx: usize) -> Result<String> {
        let game = &self.state;
        let winner = if self.game_over {
            game.player_scores()
                .iter()
                .enumerate()
                .max_by_key(|&(_, score)| score)
                .map(|(i, _)| i)
        } else {
            None
        };
        let mut other_players = game
            .players
            .iter()
            .enumerate()
            .map(|(idx, p)| PublicPlayerInfo {
                player_idx: idx,
                position: p.position,
                hand: &p.hand,
                played: &p.played,
                deck_size: p.deck_size(),
                discard_size: p.discard.len(),
                tokens: &p.tokens,
                broken_barriers: &p.broken_barriers,
            })
            .collect::<Vec<_>>();
        let player = &game.players[player_idx];
        let my_player = MyPlayer {
            info: other_players.remove(player_idx),
            trashes: player.trashes,
            can_buy: player.can_buy,
        };
        let view = PlayerView {
            map: &game.map,
            barriers: &game.barriers,
            my_player,
            other_players,
            bonuses: game.bonus_counts(),
            shop: &game.shop,
            storage: &game.storage,
            round_idx: game.round_idx,
            curr_player_idx: game.curr_player_idx,
            winner,
        };
        Ok(serde_json::to_string(&view)?)
    }
    fn do_action(
        &mut self,
        action: &PlayerAction,
        notice_cb: &mut dyn FnMut(&str, &str),
    ) -> Result<()> {
        // Take the action.
        match self.state.process_action(action, &mut rand::rng())? {
            ActionOutcome::Ok => {}
            ActionOutcome::GameOver => {
                self.game_over = true;
            }
            ActionOutcome::Moved(positions) => {
                let my_history = &mut self.history[self.state.curr_player_idx];
                let round_idx = self.state.round_idx;
                for pos in positions {
                    my_history.push((round_idx, pos.q, pos.r));
                }
            }
        }
        // Notify all human players of the action.
        for idx in self.human_player_idxs() {
            notice_cb(self.player_ids[idx].as_str(), self.view(idx)?.as_str());
        }
        Ok(())
    }
    fn human_player_idxs(&self) -> impl Iterator<Item = usize> + '_ {
        self.agents.iter().enumerate().filter_map(|(idx, agent)| {
            if agent.is_none() { Some(idx) } else { None }
        })
    }
    fn process_agents(
        &mut self,
        notice_cb: &mut dyn FnMut(&str, &str),
    ) -> Result<()> {
        const MAX_AI_ACTIONS: usize = 10_000;
        let mut actions_taken = 0;
        while !self.game_over
            && let Some(ai) = &self.agents[self.state.curr_player_idx]
        {
            if actions_taken >= MAX_AI_ACTIONS {
                return Err("AI exceeded maximum actions without ending".into());
            }
            let action = ai.choose_action(&self.state, &mut rand::rng());
            self.do_action(&action, notice_cb)?;
            actions_taken += 1;
        }
        Ok(())
    }
}
impl GameAPI for DurangoAPI {
    fn player_count_range() -> RangeInclusive<usize> {
        2..=4
    }

    fn init(players: &[PlayerInfo], params: Option<&str>) -> Result<Self> {
        let params: GameParams = match params {
            Some(p) => serde_json::from_str(p)?,
            None => GameParams {
                named_layout: "easy1".to_string(),
            },
        };
        let mut rng = rand::rng();
        let state =
            GameState::new(players.len(), &params.named_layout, &mut rng)?;
        let player_ids = players.iter().map(|p| p.id.clone()).collect();
        let agents =
            players.iter().map(|p| p.level.map(create_agent)).collect();
        let history = state
            .player_positions()
            .into_iter()
            .map(|pos| vec![(0, pos.q, pos.r)])
            .collect();
        Ok(Self {
            state,
            player_ids,
            agents,
            history,
            game_over: false,
            named_layout: params.named_layout,
        })
    }

    fn restore(player_ids: &[String], final_state: &str) -> Result<Self> {
        let fs: FinalState = serde_json::from_str(final_state)?;
        let players = fs
            .players
            .into_iter()
            .map(|fp| {
                Player::from_parts(fp.position, fp.tokens, fp.broken_barriers)
            })
            .collect();
        Ok(Self {
            state: GameState::from_parts(fs.map, players, fs.round_idx),
            player_ids: player_ids.to_vec(),
            agents: vec![],
            history: fs.history,
            game_over: true,
            named_layout: fs.named_layout,
        })
    }

    fn start(
        &mut self,
        game_id: i64,
        notice_cb: &mut dyn FnMut(&str, &str),
    ) -> Result<()> {
        let msg = format!(r#"{{"action": "start", "game_id": {game_id}}}"#);
        for idx in self.human_player_idxs() {
            notice_cb(self.player_ids[idx].as_str(), &msg);
        }
        // Advance to wait for the next player action.
        self.process_agents(notice_cb)?;
        Ok(())
    }

    fn process_action(
        &mut self,
        action: &str,
        notice_cb: &mut dyn FnMut(&str, &str),
    ) -> Result<()> {
        if self.game_over {
            return Err("Game is over".into());
        }
        let action: PlayerAction = serde_json::from_str(action)?;
        self.do_action(&action, notice_cb)?;
        // Advance to wait for the next player action.
        self.process_agents(notice_cb)?;
        Ok(())
    }

    fn is_game_over(&self) -> bool {
        self.game_over
    }

    fn final_state(&self) -> Result<String> {
        if !self.game_over {
            return Err("Game is not finished".into());
        }
        let players = self
            .state
            .players
            .iter()
            .map(|p| FinalPlayerInfo {
                position: p.position,
                card_counts: p
                    .all_cards()
                    .iter()
                    .map(|&(c, num)| BuyableCard {
                        cost: 0,
                        card: c.clone(),
                        quantity: num as u8,
                    })
                    .collect(),
                tokens: p.tokens.clone(),
                broken_barriers: p.broken_barriers.clone(),
            })
            .collect();
        let fs = FinalState {
            map: self.state.map.clone(),
            players,
            round_idx: self.state.round_idx,
            named_layout: self.named_layout.clone(),
            scores: self.state.player_scores(),
            history: self.history.clone(),
        };
        Ok(serde_json::to_string(&fs)?)
    }

    fn player_view(&self, player_id: &str) -> Result<String> {
        let player_idx = self
            .player_ids
            .iter()
            .position(|id| id == player_id)
            .ok_or("Unknown player ID")?;
        self.view(player_idx)
    }

    fn current_player_id(&self) -> &str {
        self.player_ids[self.state.curr_player_idx].as_str()
    }

    fn player_scores(&self) -> Vec<i32> {
        self.state.player_scores()
    }
}

#[test]
fn exercise_api() {
    let players = vec![PlayerInfo::human("foo"), PlayerInfo::ai("bot", 0, 5)];
    let mut game: DurangoAPI =
        GameAPI::init(&players, Some(r#"{"named_layout": "first"}"#)).unwrap();
    game.start(1234, &mut |id, msg| {
        assert_eq!(id, "foo");
        assert_eq!(msg, "{\"action\": \"start\", \"game_id\": 1234}");
    })
    .unwrap();

    let view_json = game.player_view("foo").unwrap();
    assert!(view_json.starts_with("{"));

    let mut num_notices = 0;
    game.process_action("\"FinishTurn\"", &mut |id, msg| {
        assert_eq!(id, "foo");
        assert!(msg.starts_with("{"));
        num_notices += 1;
    })
    .unwrap();
    // There should be between 2 and 6 notices,
    // depending on how many actions the AI took.
    assert!(
        (2..=6).contains(&num_notices),
        "num_notices={num_notices} out of bounds [2, 6]",
    );
}

#[test]
fn self_play() {
    let players =
        vec![PlayerInfo::ai("bot1", 0, 5), PlayerInfo::ai("bot2", 0, 5)];
    let mut game: DurangoAPI =
        GameAPI::init(&players, Some(r#"{"named_layout": "easy1"}"#)).unwrap();
    // Run until game over
    game.start(1234, &mut |_, _| {}).unwrap();
    assert!(game.is_game_over());
    // Check that the history matches the final positions
    let final_positions = game.state.player_positions();
    for (idx, pos) in final_positions.iter().enumerate() {
        let history = &game.history[idx];
        let (_, q, r) = *history.last().unwrap();
        assert_eq!(pos, &AxialCoord { q, r });
    }
    // Check that we can serialize the final state
    let final_state = game.final_state().unwrap();
    println!("Final state: {}", final_state);
    assert!(final_state.starts_with("{"));
    // Check that we can restore from the final state
    let player_ids: Vec<String> =
        players.iter().map(|p| p.id.clone()).collect();
    let restored_game: DurangoAPI =
        GameAPI::restore(&player_ids, &final_state).unwrap();
    assert_eq!(restored_game.state.player_positions(), final_positions);
    assert_eq!(restored_game.player_scores(), game.player_scores());
}

#[test]
fn player_view_preserves_other_players_order() {
    let players = vec![
        PlayerInfo::human("p0"),
        PlayerInfo::human("p1"),
        PlayerInfo::human("p2"),
        PlayerInfo::human("p3"),
    ];
    let game: DurangoAPI =
        GameAPI::init(&players, Some(r#"{"named_layout": "easy1"}"#)).unwrap();
    let view_json = game.player_view("p0").unwrap();
    let view: serde_json::Value = serde_json::from_str(&view_json).unwrap();
    let other_idxs: Vec<u64> = view["other_players"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["player_idx"].as_u64().unwrap())
        .collect();
    assert_eq!(other_idxs, vec![1, 2, 3]);
}
