use crate::cards::{BuyableCard, CardAction};
use crate::data::{
    self, AxialCoord, Barrier, BonusToken, HexDirection, HexMap, Node, Terrain,
};
use crate::graph::HexGraph;
use crate::player::Player;
use rand::prelude::SliceRandom;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

const MOVE_TYPES: [&str; 3] = ["jungle", "desert", "water"];

/// Index of a buyable card in the shop or storage.
#[derive(Serialize, Deserialize, Clone, Copy, Debug)]
pub enum BuyIndex {
    Shop(usize),
    Storage(usize),
}

#[derive(Serialize, Deserialize, Debug)]
pub struct BuyCardAction {
    pub cards: Vec<usize>,
    pub tokens: Vec<usize>,
    pub index: BuyIndex,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct MoveAction {
    pub cards: Vec<usize>,
    pub tokens: Vec<usize>,
    pub path: Vec<HexDirection>,
}
impl MoveAction {
    pub fn single_card(card: usize, path: Vec<HexDirection>) -> Self {
        Self {
            cards: vec![card],
            tokens: vec![],
            path,
        }
    }
    pub fn single_token(token: usize, path: Vec<HexDirection>) -> Self {
        Self {
            cards: vec![],
            tokens: vec![token],
            path,
        }
    }
    pub fn multi_card(cards: Vec<usize>, dir: HexDirection) -> Self {
        Self {
            cards,
            tokens: vec![],
            path: vec![dir],
        }
    }
    pub fn cave(dir: HexDirection) -> Self {
        Self {
            cards: vec![],
            tokens: vec![],
            path: vec![dir],
        }
    }
    pub fn is_free_move(&self, player: &Player) -> bool {
        if self.cards.len() == 1
            && let Some(card) = player.hand.get(self.cards[0])
        {
            return matches!(card.action, Some(CardAction::FreeMove));
        }
        self.tokens.iter().any(|&idx| {
            matches!(player.tokens.get(idx), Some(BonusToken::FreeMove))
        })
    }
}

#[derive(Serialize, Deserialize, Debug)]
pub struct DrawAction {
    pub card: Option<usize>,
    pub token: Option<usize>,
}

#[derive(Serialize, Deserialize, Debug)]
pub enum PlayerAction {
    BuyCard(BuyCardAction),
    Move(MoveAction),
    Draw(DrawAction),
    Trash(Vec<usize>),
    Discard(Vec<usize>),
    FinishTurn,
}

/// Result of performing an action via game.process_action().
pub enum ActionOutcome {
    Ok,
    Moved(Vec<AxialCoord>),
    GameOver,
}

#[derive(Clone)]
pub struct GameState {
    pub map: Arc<HexMap>,
    pub graph: Arc<HexGraph>,
    pub barriers: Vec<Barrier>,
    pub players: Vec<Player>,
    pub shop: Vec<BuyableCard>,
    pub storage: Vec<BuyableCard>,
    bonuses: Vec<(AxialCoord, Vec<BonusToken>)>,
    pub curr_player_idx: usize,
    pub round_idx: usize,
}

impl GameState {
    pub fn new(
        num_players: usize,
        preset: &str,
        rng: &mut dyn rand::RngCore,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        if !(2..=4).contains(&num_players) {
            return Err(
                format!("Invalid number of players: {num_players}").into()
            );
        }
        let map = HexMap::create_named(preset)?;
        let graph = HexGraph::new(&map);
        // Set up the barriers between boards.
        let mut barrier_types = data::ALL_BARRIER_TYPES.to_vec();
        barrier_types.shuffle(rng);
        barrier_types.truncate(map.finish_idx as usize - 1);
        let barriers = barrier_types
            .into_iter()
            .enumerate()
            .map(|(i, (terrain, cost))| Barrier {
                from_board: i,
                to_board: i + 1,
                terrain,
                cost,
                edges: edges_between_boards(&map, &graph, i, i + 1),
            })
            .collect();
        // Determine starting positions for players.
        let max_dist_indices = graph
            .dists
            .iter()
            .enumerate()
            .filter_map(
                |(i, &d)| if d == graph.max_dist { Some(i) } else { None },
            )
            .collect::<Vec<usize>>();
        if max_dist_indices.len() < num_players {
            return Err(format!(
                "Not enough distinct starting positions ({} players, but only {} max-dist positions)",
                num_players,
                max_dist_indices.len()
            ).into());
        }
        let players = max_dist_indices
            .into_iter()
            .take(num_players)
            .map(|start_idx| {
                let start_pos = map.coord_at_idx(start_idx).unwrap();
                Player::new(start_pos, rng)
            })
            .collect();
        // Initialize cave bonuses.
        let mut all_tokens = data::ALL_BONUS_TOKENS.to_vec();
        all_tokens.shuffle(rng);
        let bonuses = map
            .all_nodes()
            .filter_map(|(pos, node)| {
                if node.terrain == Terrain::Cave && all_tokens.len() >= 4 {
                    Some((pos, all_tokens.split_off(all_tokens.len() - 4)))
                } else {
                    None
                }
            })
            .collect();
        Ok(Self {
            map: Arc::new(map),
            graph: Arc::new(graph),
            barriers,
            players,
            shop: vec![
                // Scout
                BuyableCard::regular(2, [2, 0, 0]),
                // Jack of all trades
                BuyableCard::regular(4, [1, 1, 1]),
                // Photographer
                BuyableCard::regular(4, [0, 2, 0]),
                // Trailblazer
                BuyableCard::regular(6, [3, 0, 0]),
                // Treasure chest
                BuyableCard::single_use(6, [0, 4, 0]),
                // Transmitter
                BuyableCard::action(8, CardAction::FreeBuy, true),
            ],
            storage: vec![
                // Captain
                BuyableCard::regular(4, [0, 0, 3]),
                // Compass
                BuyableCard::action(4, CardAction::Draw(3), true),
                // Journalist
                BuyableCard::regular(6, [0, 3, 0]),
                // Giant Machete
                BuyableCard::single_use(6, [6, 0, 0]),
                // Travel log
                BuyableCard::action(6, CardAction::DrawAndTrash(2), true),
                // Adventurer
                BuyableCard::regular(8, [2, 2, 2]),
                // Propeller plane
                BuyableCard::single_use(8, [4, 4, 4]),
                // Cartographer
                BuyableCard::action(8, CardAction::Draw(2), false),
                // Scientist
                BuyableCard::action(8, CardAction::DrawAndTrash(1), false),
                // Millionaire
                BuyableCard::regular(10, [0, 4, 0]),
                // Pioneer
                BuyableCard::regular(10, [5, 0, 0]),
                // Native
                BuyableCard::action(10, CardAction::FreeMove, false),
            ],
            bonuses,
            curr_player_idx: 0,
            round_idx: 0,
        })
    }

    /// Assemble a minimum game state from its parts.
    pub(crate) fn from_parts(
        map: HexMap,
        players: Vec<Player>,
        round_idx: usize,
    ) -> Self {
        Self {
            graph: Arc::new(HexGraph::new(&map)),
            map: Arc::new(map),
            barriers: vec![],
            players,
            shop: vec![],
            storage: vec![],
            bonuses: vec![],
            curr_player_idx: 0,
            round_idx,
        }
    }

    /// The player whose turn it is.
    pub fn curr_player(&self) -> &Player {
        &self.players[self.curr_player_idx]
    }

    fn curr_player_mut(&mut self) -> &mut Player {
        &mut self.players[self.curr_player_idx]
    }

    /// How many players are in the game.
    pub fn num_players(&self) -> usize {
        self.players.len()
    }

    /// Positions of all players in the game.
    pub fn player_positions(&self) -> Vec<AxialCoord> {
        self.players.iter().map(|p| p.position).collect()
    }

    /// Positions and counts of all cave bonuses in the game.
    pub fn bonus_counts(&self) -> Vec<(&AxialCoord, usize)> {
        self.bonuses
            .iter()
            .map(|(pos, toks)| (pos, toks.len()))
            .collect()
    }

    /// Is the specified node occupied by a player other than the current player?
    pub fn is_occupied(&self, pos: AxialCoord) -> bool {
        self.players
            .iter()
            .enumerate()
            .any(|(i, p)| p.position == pos && i != self.curr_player_idx)
    }

    /// Which players (if any) are on a finish hex?
    pub fn players_at_finish(&self) -> Vec<usize> {
        self.players
            .iter()
            .enumerate()
            .filter(|(_, p)| self.map.is_finish(p.position))
            .map(|(i, _)| i)
            .collect()
    }

    /// Are any players on a finish hex?
    pub fn any_finished_player(&self) -> bool {
        self.players.iter().any(|p| self.map.is_finish(p.position))
    }

    /// Score each player, for determining who won.
    pub fn player_scores(&self) -> Vec<i32> {
        self.players
            .iter()
            .map(|p| {
                let pos_idx = self.map.node_idx(p.position).unwrap();
                let remaining_dist = self.graph.dists[pos_idx];
                let mut score = self.graph.max_dist - remaining_dist
                    + p.broken_barriers.len() as i32;
                if remaining_dist == 0 {
                    score += 1000; // bonus for finishing
                }
                score
            })
            .collect()
    }

    /// Process deterministic actions that do not require an RNG.
    pub(crate) fn process_deterministic_action(
        &mut self,
        action: &PlayerAction,
    ) -> Result<ActionOutcome, String> {
        match action {
            PlayerAction::BuyCard(buy) => {
                self.handle_buy(buy)?;
                Ok(ActionOutcome::Ok)
            }
            PlayerAction::Move(mv) => {
                let positions = self.handle_move(mv)?;
                Ok(ActionOutcome::Moved(positions))
            }
            PlayerAction::Trash(trash) => {
                self.handle_trash(trash)?;
                Ok(ActionOutcome::Ok)
            }
            PlayerAction::Discard(cards) => {
                validate_unique_indices(
                    cards,
                    self.curr_player().hand.len(),
                    "card",
                )?;
                self.curr_player_mut().discard_cards(cards);
                Ok(ActionOutcome::Ok)
            }
            PlayerAction::Draw(_) | PlayerAction::FinishTurn => {
                Err("Action requires RNG".into())
            }
        }
    }

    /// Process the specified `action` for the current player.
    pub fn process_action(
        &mut self,
        action: &PlayerAction,
        rng: &mut dyn rand::RngCore,
    ) -> Result<ActionOutcome, String> {
        match action {
            PlayerAction::Draw(draw) => {
                self.handle_draw(draw, rng)?;
                Ok(ActionOutcome::Ok)
            }
            PlayerAction::FinishTurn => {
                self.curr_player_mut().finish_turn(rng);
                self.curr_player_idx += 1;
                if self.curr_player_idx == self.players.len() {
                    self.round_idx += 1;
                    self.curr_player_idx = 0;
                    if self.any_finished_player() {
                        return Ok(ActionOutcome::GameOver);
                    }
                }
                Ok(ActionOutcome::Ok)
            }
            _ => self.process_deterministic_action(action),
        }
    }

    pub fn has_open_shop(&self) -> bool {
        self.shop.len() < 6
    }

    pub fn buyable_card(&self, idx: &BuyIndex) -> &BuyableCard {
        match idx {
            BuyIndex::Shop(i) => &self.shop[*i],
            BuyIndex::Storage(i) => &self.storage[*i],
        }
    }

    pub fn all_buyable_cards(
        &self,
    ) -> Box<dyn Iterator<Item = &BuyableCard> + '_> {
        Box::new(self.buyable_cards(self.has_open_shop()).map(|(_, c)| c))
    }

    pub(crate) fn buyable_cards(
        &self,
        include_storage: bool,
    ) -> impl Iterator<Item = (BuyIndex, &BuyableCard)> {
        let storage = if include_storage {
            &self.storage[..]
        } else {
            &[]
        };
        self.shop
            .iter()
            .enumerate()
            .map(|(i, c)| (BuyIndex::Shop(i), c))
            .chain(
                storage
                    .iter()
                    .enumerate()
                    .map(|(i, c)| (BuyIndex::Storage(i), c)),
            )
    }

    fn handle_buy(&mut self, buy: &BuyCardAction) -> Result<(), String> {
        let bcard = match buy.index {
            BuyIndex::Shop(i) => self.shop.get(i),
            BuyIndex::Storage(i) => self.storage.get(i),
        }
        .ok_or_else(|| format!("Invalid buy index: {:?}", buy.index))?;
        if bcard.quantity == 0 {
            return Err("Card is out of stock".into());
        }
        let player = self.curr_player();
        let hand = &player.hand;
        let tokens = &player.tokens;
        validate_unique_indices(&buy.cards, hand.len(), "card")?;
        validate_unique_indices(&buy.tokens, tokens.len(), "token")?;
        let mut num_double_use = 0usize;
        for &i in &buy.tokens {
            match tokens[i] {
                BonusToken::Desert(_) => {}
                BonusToken::DoubleUse => num_double_use += 1,
                other => {
                    return Err(format!(
                        "Cannot use token {other:?} when buying a card"
                    ));
                }
            }
        }
        let bucks: u8 = buy
            .cards
            .iter()
            .map(|&i| hand[i].gold_value())
            .chain(buy.tokens.iter().map(|&i| tokens[i].gold_value()))
            .sum();
        let mut is_free_buy = false;
        if bucks < bcard.cost {
            // Check if we're trying to use a FreeBuy card.
            if buy.cards.len() == 1
                && matches!(
                    hand[buy.cards[0]].action,
                    Some(CardAction::FreeBuy)
                )
            {
                is_free_buy = true;
            } else {
                return Err(format!(
                    "Not enough gold: have {}, need {}",
                    bucks / 2,
                    bcard.cost / 2
                ));
            }
        }
        if !is_free_buy && !player.can_buy {
            return Err("Can only buy one card per turn".into());
        }
        // Identify any single-use cards used to pay for the purchase. Note that
        // it's possible to use a single-use card as part of the payment without
        // triggering the single-use condition, so we only want to trash it if
        // it's actually providing non-default value (gold or a free buy).
        let mut single_use_idxs: Vec<usize> = buy
            .cards
            .iter()
            .cloned()
            .filter(|&i| {
                hand[i].single_use && (is_free_buy || hand[i].gold_value() > 1)
            })
            .collect();
        // Each DoubleUse token saves one single-use card from being trashed.
        for _ in 0..num_double_use {
            single_use_idxs.pop();
        }
        let card = bcard.to_card();
        if is_free_buy {
            // Just take the card without moving from storage to shop.
            match buy.index {
                BuyIndex::Shop(i) => {
                    take_card(&mut self.shop, i);
                }
                BuyIndex::Storage(i) => {
                    take_card(&mut self.storage, i);
                }
            }
        } else {
            // Move the card from storage to shop if needed, then take it.
            let shop_idx = match buy.index {
                BuyIndex::Shop(i) => i,
                BuyIndex::Storage(i) => {
                    if !self.has_open_shop() {
                        return Err(
                            "Cannot buy from storage while shop is full".into(),
                        );
                    }
                    self.shop.push(self.storage.swap_remove(i));
                    self.shop.len() - 1
                }
            };
            take_card(&mut self.shop, shop_idx);
        }
        // Add the newly-bought card to the player's discard pile.
        let p = self.curr_player_mut();
        p.discard.push(card);
        // Move non-single-use paid cards to played, and remove all paid cards
        // from hand (effectively trashing the single-use ones).
        for &i in &buy.cards {
            if !single_use_idxs.contains(&i) {
                p.played.push(p.hand[i]);
            }
        }
        p.trash_cards(&buy.cards);
        // Ensure we only buy one card per turn (excluding free buys).
        if !is_free_buy {
            p.can_buy = false;
        }
        // Trash any used tokens.
        p.trash_tokens(&buy.tokens);
        // Ensure the shop remains sorted by cost. We only ever remove from
        // storage, so no need to re-sort that.
        self.shop.sort_unstable_by_key(|c| c.cost);
        Ok(())
    }

    /// Returns the sequence of hex coordinates actually entered during the move.
    fn handle_move(
        &mut self,
        mv: &MoveAction,
    ) -> Result<Vec<AxialCoord>, String> {
        if mv.path.is_empty() {
            return Err("Must move at least once".into());
        }
        let player = self.curr_player();
        validate_unique_indices(&mv.cards, player.hand.len(), "card")?;
        validate_unique_indices(&mv.tokens, player.tokens.len(), "token")?;
        let has_share_hex = mv
            .tokens
            .iter()
            .any(|&i| player.tokens[i] == BonusToken::ShareHex);

        match self.trace_move_path(&mv.path, has_share_hex)? {
            TracedPath::Cave(cave_pos) => {
                if !mv.cards.is_empty() {
                    return Err("Cannot use cards to visit a cave".into());
                }
                if !mv.tokens.is_empty() {
                    return Err("Cannot use tokens to visit a cave".into());
                }
                if self.curr_player().visited_caves.contains(&cave_pos) {
                    return Err(
                        "Already visited this cave, must move away before returning"
                            .into(),
                    );
                }
                self.give_bonus(cave_pos)?;
                Ok(Vec::new())
            }
            TracedPath::Step {
                dest,
                moved_positions,
                mut broken_barriers,
                cost,
            } => {
                let trash_cards =
                    self.validate_move_payment(mv, cost, &broken_barriers)?;
                // Update player position, cards, caves, tokens, and barriers.
                let player = self.curr_player_mut();
                player.position = dest;
                if trash_cards {
                    player.trash_cards(&mv.cards);
                } else {
                    player.mark_played(&mv.cards);
                }
                player
                    .visited_caves
                    .retain(|&cave_pos| dest.is_adjacent(cave_pos));
                player.trash_tokens(&mv.tokens);
                broken_barriers.sort_unstable_by(|a, b| b.cmp(a));
                for idx in broken_barriers {
                    let barrier = self.barriers.swap_remove(idx);
                    self.curr_player_mut().broken_barriers.push(
                        data::BrokenBarrier {
                            terrain: barrier.terrain,
                            cost: barrier.cost,
                        },
                    );
                }
                Ok(moved_positions)
            }
        }
    }

    fn trace_move_path(
        &self,
        path: &[HexDirection],
        allow_occupied: bool,
    ) -> Result<TracedPath, String> {
        let mut pos = self.curr_player().position;
        let mut board_idx = self
            .map
            .node_at(pos)
            .ok_or::<String>("Invalid position".into())?
            .board_idx as usize;
        let mut cost: Option<PathCost> = None;
        let mut broken_barriers: Vec<usize> = Vec::new();
        let mut moved_positions: Vec<AxialCoord> = Vec::new();

        for dir in path {
            let next_pos = dir.neighbor_coord(pos);
            let next_node = self
                .map
                .node_at(next_pos)
                .ok_or_else(|| format!("No node at position {next_pos:?}"))?;
            let next_board_idx = next_node.board_idx as usize;

            if let Some(barrier_idx) =
                self.barrier_index(board_idx, next_board_idx)
                && !broken_barriers.contains(&barrier_idx)
            {
                let bar = &self.barriers[barrier_idx];
                if let Some(t) = bar.terrain.move_index() {
                    add_movement_cost(&mut cost, t, bar.cost)?;
                } else if bar.terrain == Terrain::Swamp {
                    if path.len() != 1 {
                        return Err(format!(
                            "Can only move one step when discarding/trashing cards, got {}",
                            path.len()
                        ));
                    }
                    cost = Some(PathCost::Cards {
                        count: bar.cost,
                        trash: false,
                    });
                } else {
                    return Err(format!("Invalid barrier: {bar:?}"));
                }
                broken_barriers.push(barrier_idx);
            } else {
                match next_node.terrain {
                    Terrain::Invalid => {
                        return Err(format!(
                            "Cannot move onto invalid terrain {next_pos:?}"
                        ));
                    }
                    Terrain::Cave => {
                        if path.len() != 1 {
                            return Err("Can only visit adjacent caves".into());
                        }
                        return Ok(TracedPath::Cave(next_pos));
                    }
                    Terrain::Swamp | Terrain::Village => {
                        if path.len() != 1 {
                            return Err(format!(
                                "Can only move one step when discarding/trashing cards, got {}",
                                path.len()
                            ));
                        }
                        cost = Some(PathCost::Cards {
                            count: next_node.cost,
                            trash: next_node.terrain == Terrain::Village,
                        });
                    }
                    terrain => {
                        let t = terrain.move_index().unwrap();
                        add_movement_cost(&mut cost, t, next_node.cost)?;
                    }
                }
                if self.is_occupied(next_pos) && !allow_occupied {
                    return Err(format!(
                        "Cannot move to occupied node {next_pos:?}"
                    ));
                }
                moved_positions.push(next_pos);
                pos = next_pos;
            }
            board_idx = next_board_idx;
        }

        Ok(TracedPath::Step {
            dest: pos,
            moved_positions,
            broken_barriers,
            cost: cost.expect("non-empty path always sets cost"),
        })
    }

    fn validate_move_payment(
        &self,
        mv: &MoveAction,
        mut cost: PathCost,
        broken_barriers: &[usize],
    ) -> Result<bool, String> {
        let player = self.curr_player();
        let hand = &player.hand;
        let tokens = &player.tokens;

        if mv.is_free_move(player) {
            if mv.path.len() != 1 {
                return Err(format!(
                    "Only one step allowed for free movement, got {}",
                    mv.path.len()
                ));
            }
            cost = match broken_barriers.first() {
                None => PathCost::Movement {
                    terrain_idx: 0,
                    amount: 0,
                },
                Some(&barrier_idx) => {
                    let barrier = &self.barriers[barrier_idx];
                    match barrier.terrain {
                        Terrain::Jungle | Terrain::Desert | Terrain::Water => {
                            return Err(
                                "Cannot break barriers with a free move".into(),
                            );
                        }
                        Terrain::Swamp => PathCost::Cards {
                            count: barrier.cost,
                            trash: false,
                        },
                        _ => {
                            return Err(format!(
                                "Invalid barrier: {barrier:?}"
                            ));
                        }
                    }
                }
            };
        }

        match cost {
            PathCost::Cards { count, trash } => {
                if mv.cards.len() != count as usize {
                    return Err(format!(
                        "Need {count} cards to discard/trash, but got {}",
                        mv.cards.len()
                    ));
                }
                if mv.tokens.len() > 1
                    || (mv.tokens.len() == 1
                        && tokens[mv.tokens[0]] != BonusToken::ShareHex)
                {
                    return Err(
                        "Only the ShareHex token can be used when discarding/trashing cards"
                            .into(),
                    );
                }
                Ok(trash)
            }
            PathCost::Movement {
                terrain_idx,
                amount,
            } => {
                if !mv.cards.is_empty() {
                    if mv.cards.len() != 1 {
                        return Err(format!(
                            "Must use a single card to move, got {}",
                            mv.cards.len()
                        ));
                    }
                    let mut has_swap = false;
                    let mut has_double_use = false;
                    for &i in &mv.tokens {
                        match tokens[i] {
                            BonusToken::ShareHex => {}
                            BonusToken::SwapSymbol => has_swap = true,
                            BonusToken::DoubleUse => has_double_use = true,
                            other => {
                                return Err(format!(
                                    "Cannot combine token {other:?} with card movement"
                                ));
                            }
                        }
                    }
                    let card = &hand[mv.cards[0]];
                    let available = if has_swap {
                        *card.movement.iter().max().unwrap()
                    } else {
                        card.movement[terrain_idx]
                    };
                    if amount > available {
                        return Err(format!(
                            "Need {amount}+ {} movement, but card {card:?} has {available}",
                            MOVE_TYPES[terrain_idx]
                        ));
                    }
                    Ok(card.single_use && !has_double_use)
                } else if !mv.tokens.is_empty() {
                    let mut num_share_hex = 0;
                    for &i in &mv.tokens {
                        match tokens[i] {
                            BonusToken::FreeMove => {}
                            BonusToken::ShareHex => num_share_hex += 1,
                            BonusToken::SwapSymbol => {
                                return Err(
                                    "Only cards can have their symbols swapped"
                                        .into(),
                                );
                            }
                            tok => {
                                let Some((t, m)) = tok.movement() else {
                                    return Err(format!(
                                        "Cannot use token {tok:?} to move"
                                    ));
                                };
                                if amount > 0
                                    && (t != terrain_idx || amount > m)
                                {
                                    return Err(format!(
                                        "Need {amount}+ {} movement, cannot use token {tok:?}",
                                        MOVE_TYPES[terrain_idx]
                                    ));
                                }
                            }
                        }
                    }
                    if num_share_hex > 1 {
                        return Err(
                            "Can only use one ShareHex token per move".into()
                        );
                    }
                    let num_move_tokens = mv.tokens.len() - num_share_hex;
                    if num_move_tokens != 1 {
                        return Err(format!(
                            "Must use exactly one movement token to move, got {num_move_tokens}"
                        ));
                    }
                    Ok(false)
                } else {
                    Err("Must use cards or tokens to move".into())
                }
            }
        }
    }

    fn handle_draw(
        &mut self,
        draw: &DrawAction,
        rng: &mut dyn rand::RngCore,
    ) -> Result<(), String> {
        let p = self.curr_player_mut();
        let hand_size = p.hand.len();
        let num_tokens = p.tokens.len();
        if let Some(i) = draw.card {
            let card = *p.hand.get(i).ok_or_else(|| {
                format!(
                    "Invalid card index {i}, given {hand_size} cards in hand"
                )
            })?;
            let (draw_n, trash_n) = match card.action {
                Some(CardAction::Draw(n)) => (n, 0),
                Some(CardAction::DrawAndTrash(n)) => (n, n),
                _ => {
                    return Err(format!(
                        "Cannot use card {card:?} to draw more cards"
                    ));
                }
            };
            let mut is_single_use = card.single_use;
            // Check for a DoubleUse token. Any other tokens are not allowed.
            if let Some(tidx) = draw.token {
                let tok = *p.tokens.get(tidx).ok_or_else(|| {
                    format!(
                        "Invalid token index {tidx}, given {num_tokens} tokens"
                    )
                })?;
                if tok == BonusToken::DoubleUse {
                    is_single_use = false;
                } else {
                    return Err(format!(
                        "Cannot use token {tok:?} when drawing cards with a card",
                    ));
                }
            }
            p.fill_hand(hand_size + draw_n, rng);
            p.trashes += trash_n;
            if is_single_use {
                p.trash_cards(&[i]);
            } else {
                p.mark_played(&[i]);
            }
            if let Some(tidx) = draw.token {
                p.tokens.swap_remove(tidx);
            }
        } else if let Some(i) = draw.token {
            let tok = *p.tokens.get(i).ok_or_else(|| {
                format!("Invalid token index {i}, given {num_tokens} tokens")
            })?;
            match tok {
                BonusToken::DrawCard => p.fill_hand(hand_size + 1, rng),
                BonusToken::TrashCard => p.trashes += 1,
                BonusToken::ReplaceHand => p.replace_hand(rng),
                _ => {
                    return Err(format!(
                        "Cannot use token {tok:?} to draw cards"
                    ));
                }
            }
            p.tokens.swap_remove(i);
        } else {
            return Err(
                "Must specify a card or token to use for drawing cards".into(),
            );
        }
        Ok(())
    }

    fn handle_trash(&mut self, trash: &[usize]) -> Result<(), String> {
        let num_to_trash = trash.len();
        let num_allowed = self.curr_player().trashes;
        if num_to_trash > num_allowed {
            return Err(format!(
                "Cannot trash {} cards when {} are allowed",
                num_to_trash, num_allowed,
            ));
        }
        validate_unique_indices(trash, self.curr_player().hand.len(), "card")?;
        let p = self.curr_player_mut();
        p.trash_cards(trash);
        p.trashes -= num_to_trash;
        Ok(())
    }

    pub fn can_visit_cave(&self, pos: AxialCoord) -> bool {
        self.bonuses
            .iter()
            .any(|(p, tokens)| *p == pos && !tokens.is_empty())
            && !self.curr_player().visited_caves.contains(&pos)
    }

    #[cfg(test)]
    pub(crate) fn set_cave_bonuses_for_test(
        &mut self,
        bonuses: Vec<(AxialCoord, Vec<BonusToken>)>,
    ) {
        self.bonuses = bonuses;
    }

    fn give_bonus(&mut self, pos: AxialCoord) -> Result<(), String> {
        let tokens = self
            .bonuses
            .iter_mut()
            .find_map(|(p, tokens)| if *p == pos { Some(tokens) } else { None })
            .ok_or(format!("No cave at {pos:?}"))?;
        let tok = tokens
            .pop()
            .ok_or(format!("No bonus tokens remaining in cave at {pos:?}"))?;
        let p = self.curr_player_mut();
        p.tokens.push(tok);
        p.visited_caves.push(pos);
        Ok(())
    }

    /// Get the neighboring nodes of a given coordinate.
    pub fn neighbors_of(
        &self,
        coord: AxialCoord,
    ) -> impl Iterator<Item = (HexDirection, AxialCoord, &Node)> {
        self.graph.neighbors_of(&self.map, coord)
    }

    /// Get the barrier index (if any) between two boards.
    pub fn barrier_index(
        &self,
        from_board: usize,
        to_board: usize,
    ) -> Option<usize> {
        if from_board >= to_board {
            return None;
        }
        self.barriers
            .iter()
            .position(|b| b.from_board == from_board && b.to_board == to_board)
    }
}

enum PathCost {
    Movement { terrain_idx: usize, amount: u8 },
    Cards { count: u8, trash: bool },
}

enum TracedPath {
    Cave(AxialCoord),
    Step {
        dest: AxialCoord,
        moved_positions: Vec<AxialCoord>,
        broken_barriers: Vec<usize>,
        cost: PathCost,
    },
}

fn add_movement_cost(
    cost: &mut Option<PathCost>,
    terrain_idx: usize,
    amount: u8,
) -> Result<(), String> {
    match cost {
        None => {
            *cost = Some(PathCost::Movement {
                terrain_idx,
                amount,
            });
            Ok(())
        }
        Some(PathCost::Movement {
            terrain_idx: prev_t,
            amount: total,
        }) if *prev_t == terrain_idx => {
            *total += amount;
            Ok(())
        }
        Some(PathCost::Movement {
            terrain_idx: prev_t,
            ..
        }) => Err(format!(
            "Path must contain a single movement type, mixed {} and {}",
            MOVE_TYPES[*prev_t], MOVE_TYPES[terrain_idx]
        )),
        Some(PathCost::Cards { .. }) => {
            Err("Can only move one step when discarding/trashing cards".into())
        }
    }
}

fn validate_unique_indices(
    indices: &[usize],
    len: usize,
    label: &str,
) -> Result<(), String> {
    for (pos, &i) in indices.iter().enumerate() {
        if i >= len {
            return Err(format!(
                "Invalid {label} index {i}, given {len} {label}s"
            ));
        }
        if indices[pos + 1..].contains(&i) {
            return Err(format!("Duplicate {label} index {i}"));
        }
    }
    Ok(())
}

fn take_card(cards: &mut Vec<BuyableCard>, idx: usize) {
    if let Some(card) = cards.get_mut(idx) {
        card.quantity -= 1;
        if card.quantity == 0 {
            cards.swap_remove(idx);
        }
    }
}

/// Finds all edges between two boards.
fn edges_between_boards(
    map: &HexMap,
    graph: &HexGraph,
    from_board: usize,
    to_board: usize,
) -> Vec<(AxialCoord, HexDirection)> {
    let mut edges = Vec::new();
    for (node_idx, (coord, node)) in map.all_nodes().enumerate() {
        if node.board_idx as usize != from_board {
            continue;
        }
        for (nbr_idx, dir) in graph.neighbor_indices(node_idx) {
            if let Some(nbr_node) = map.node_at_idx(nbr_idx)
                && nbr_node.board_idx as usize == to_board
            {
                edges.push((coord, dir));
            }
        }
    }
    edges
}

//////////////////////////
// Tests                //
//////////////////////////

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initialization() {
        let game = GameState::new(4, "easy1", &mut rand::rng()).unwrap();
        assert_eq!(game.players.len(), 4);
        assert_eq!(game.shop.len(), 6);
        assert_eq!(game.storage.len(), 12);
    }

    #[test]
    fn buy_mixed_single_use_preserves_unspent_hand() {
        use crate::cards::Card;
        let rng = &mut rand::rng();
        let mut game = GameState::new(2, "easy1", rng).unwrap();
        let p = &mut game.players[0];
        p.hand = vec![
            // Treasure chest (4 gold = 8 half-gold, single-use)
            Card {
                movement: [0, 4, 0],
                single_use: true,
                action: None,
            },
            Card::explorer(),
            Card::sailor(),
        ];
        // Buy a card using only cards 0 and 1, leaving Sailor (index 2) unspent.
        let action = PlayerAction::BuyCard(BuyCardAction {
            cards: vec![0, 1],
            tokens: vec![],
            index: BuyIndex::Shop(0),
        });
        game.process_action(&action, rng).unwrap();
        assert_eq!(game.players[0].hand, vec![Card::sailor()]);
        assert_eq!(game.players[0].played, vec![Card::explorer()]);
    }

    #[test]
    fn buy_with_single_use_non_gold_card_does_not_trash() {
        use crate::cards::Card;
        let rng = &mut rand::rng();
        let mut game = GameState::new(2, "easy1", rng).unwrap();
        let machete = Card {
            movement: [6, 0, 0],
            single_use: true,
            action: None,
        };
        game.players[0].hand = vec![machete, Card::traveler()];
        // Buy Scout (cost 2) using Giant Machete (default 0.5 gold) + Traveler (1 gold).
        let action = PlayerAction::BuyCard(BuyCardAction {
            cards: vec![0, 1],
            tokens: vec![],
            index: BuyIndex::Shop(0),
        });
        game.process_action(&action, rng).unwrap();
        assert!(game.players[0].hand.is_empty());
        assert!(game.players[0].played.contains(&machete));
    }

    #[test]
    fn buy_with_double_use_keeps_single_use_card() {
        use crate::cards::Card;
        let rng = &mut rand::rng();
        let mut game = GameState::new(2, "easy1", rng).unwrap();
        let chest = Card {
            movement: [0, 4, 0],
            single_use: true,
            action: None,
        };
        game.players[0].hand = vec![chest];
        game.players[0].tokens = vec![BonusToken::DoubleUse];
        let action = PlayerAction::BuyCard(BuyCardAction {
            cards: vec![0],
            tokens: vec![0],
            index: BuyIndex::Shop(0),
        });
        game.process_action(&action, rng).unwrap();
        assert!(game.players[0].tokens.is_empty());
        assert_eq!(game.players[0].played, vec![chest]);

        // Also test FreeBuy (Transmitter) with DoubleUse.
        let transmitter = Card {
            movement: [0, 0, 0],
            single_use: true,
            action: Some(CardAction::FreeBuy),
        };
        game.players[0].hand = vec![transmitter];
        game.players[0].tokens = vec![BonusToken::DoubleUse];
        let free_buy = PlayerAction::BuyCard(BuyCardAction {
            cards: vec![0],
            tokens: vec![0],
            index: BuyIndex::Storage(0),
        });
        game.process_action(&free_buy, rng).unwrap();
        assert!(game.players[0].tokens.is_empty());
        assert!(game.players[0].played.contains(&transmitter));

        // Invalid token in buy should be rejected.
        game.players[0].can_buy = true;
        game.players[0].hand = vec![Card::traveler()];
        game.players[0].tokens = vec![BonusToken::FreeMove];
        let bad_buy = PlayerAction::BuyCard(BuyCardAction {
            cards: vec![0],
            tokens: vec![0],
            index: BuyIndex::Shop(0),
        });
        assert!(game.process_action(&bad_buy, rng).is_err());
    }

    #[test]
    fn move_with_mismatched_terrain_token_rejected() {
        let rng = &mut rand::rng();
        let map = HexMap::from_test_nodes(
            &[(0, 0, Terrain::Jungle, 1, 0), (1, 0, Terrain::Water, 2, 1)],
            1,
        );
        let mut p = Player::new(AxialCoord { q: 0, r: 0 }, rng);
        p.tokens = vec![BonusToken::Jungle(1)];
        let mut game = GameState::from_parts(map, vec![p], 0);
        let mv = PlayerAction::Move(MoveAction::single_token(
            0,
            vec![HexDirection::East],
        ));
        assert!(game.process_action(&mv, rng).is_err());
    }

    #[test]
    fn swamp_barrier_from_village_does_not_trash_cards() {
        use crate::cards::Card;
        let rng = &mut rand::rng();
        let map = HexMap::from_test_nodes(
            &[
                (0, 0, Terrain::Village, 1, 0),
                (1, 0, Terrain::Jungle, 1, 1),
            ],
            1,
        );
        let mut p = Player::new(AxialCoord { q: 0, r: 0 }, rng);
        p.hand = vec![Card::explorer()];
        let mut game = GameState::from_parts(map, vec![p], 0);
        game.barriers.push(Barrier {
            from_board: 0,
            to_board: 1,
            terrain: Terrain::Swamp,
            cost: 1,
            edges: vec![],
        });
        let mv = PlayerAction::Move(MoveAction::multi_card(
            vec![0],
            HexDirection::East,
        ));
        game.process_action(&mv, rng).unwrap();
        assert_eq!(game.players[0].played, vec![Card::explorer()]);
        assert!(game.barriers.is_empty());
    }

    #[test]
    fn move_barrier_reentry_and_double_barrier() {
        use crate::cards::Card;
        let rng = &mut rand::rng();
        // Re-entry test: A(0,0) b0, C(0,1) b0, B(1,0) b1, D(1,1) b1
        let map = HexMap::from_test_nodes(
            &[
                (0, 0, Terrain::Jungle, 1, 0),
                (0, 1, Terrain::Jungle, 1, 0),
                (1, 0, Terrain::Jungle, 1, 1),
                (1, 1, Terrain::Jungle, 1, 1),
            ],
            2,
        );
        let mut p = Player::new(AxialCoord { q: 0, r: 0 }, rng);
        p.hand = vec![Card {
            movement: [3, 0, 0],
            single_use: false,
            action: None,
        }];
        let mut game = GameState::from_parts(map, vec![p], 0);
        game.barriers.push(Barrier {
            from_board: 0,
            to_board: 1,
            terrain: Terrain::Jungle,
            cost: 1,
            edges: vec![],
        });
        let mv = PlayerAction::Move(MoveAction::single_card(
            0,
            vec![
                HexDirection::East,      // break 0->1
                HexDirection::SouthEast, // move A(0,0) -> C(0,1) on board 0
                HexDirection::East,      // move C(0,1) -> D(1,1) on board 1
            ],
        ));
        game.process_action(&mv, rng).unwrap();
        assert_eq!(game.players[0].position, AxialCoord { q: 1, r: 1 });
        assert!(game.barriers.is_empty());

        // Double barrier test: A(0,0) b0 | B(1,0) b1 | C(2,0) b2
        let map2 = HexMap::from_test_nodes(
            &[
                (0, 0, Terrain::Jungle, 1, 0),
                (1, 0, Terrain::Jungle, 1, 1),
                (2, 0, Terrain::Jungle, 1, 2),
            ],
            3,
        );
        let mut p2 = Player::new(AxialCoord { q: 0, r: 0 }, rng);
        p2.hand = vec![Card {
            movement: [4, 0, 0],
            single_use: false,
            action: None,
        }];
        let mut game2 = GameState::from_parts(map2, vec![p2], 0);
        game2.barriers.push(Barrier {
            from_board: 0,
            to_board: 1,
            terrain: Terrain::Jungle,
            cost: 1,
            edges: vec![],
        });
        game2.barriers.push(Barrier {
            from_board: 1,
            to_board: 2,
            terrain: Terrain::Jungle,
            cost: 1,
            edges: vec![],
        });
        let mv2 = PlayerAction::Move(MoveAction::single_card(
            0,
            vec![
                HexDirection::East, // break 0->1
                HexDirection::East, // move to B
                HexDirection::East, // break 1->2
                HexDirection::East, // move to C
            ],
        ));
        game2.process_action(&mv2, rng).unwrap();
        assert_eq!(game2.players[0].position, AxialCoord { q: 2, r: 0 });
        assert!(game2.barriers.is_empty());
        assert_eq!(game2.players[0].broken_barriers.len(), 2);
    }

    #[test]
    fn invalid_and_duplicate_indices_return_err() {
        use crate::cards::Card;
        let rng = &mut rand::rng();
        let mut game = GameState::new(2, "easy1", rng).unwrap();
        game.players[0].hand = vec![Card::traveler()];
        game.players[0].tokens = vec![BonusToken::Desert(1)];
        game.players[0].trashes = 2;

        // Out-of-bounds buy index / card / token.
        assert!(
            game.process_action(
                &PlayerAction::BuyCard(BuyCardAction {
                    cards: vec![0],
                    tokens: vec![],
                    index: BuyIndex::Shop(99),
                }),
                rng,
            )
            .is_err()
        );
        assert!(
            game.process_action(
                &PlayerAction::BuyCard(BuyCardAction {
                    cards: vec![99],
                    tokens: vec![],
                    index: BuyIndex::Shop(0),
                }),
                rng,
            )
            .is_err()
        );
        // Duplicate card index to double-count gold.
        assert!(
            game.process_action(
                &PlayerAction::BuyCard(BuyCardAction {
                    cards: vec![0, 0],
                    tokens: vec![],
                    index: BuyIndex::Shop(1),
                }),
                rng,
            )
            .is_err()
        );
        // Duplicate token index.
        assert!(
            game.process_action(
                &PlayerAction::BuyCard(BuyCardAction {
                    cards: vec![],
                    tokens: vec![0, 0],
                    index: BuyIndex::Shop(1),
                }),
                rng,
            )
            .is_err()
        );
        // Out-of-bounds / duplicate discard and trash.
        assert!(
            game.process_action(&PlayerAction::Discard(vec![99]), rng)
                .is_err()
        );
        assert!(
            game.process_action(&PlayerAction::Discard(vec![0, 0]), rng)
                .is_err()
        );
        assert!(
            game.process_action(&PlayerAction::Trash(vec![99]), rng)
                .is_err()
        );
        assert!(
            game.process_action(&PlayerAction::Trash(vec![0, 0]), rng)
                .is_err()
        );
        // Out-of-bounds move card / token.
        assert!(
            game.process_action(
                &PlayerAction::Move(MoveAction::single_card(
                    99,
                    vec![HexDirection::East],
                )),
                rng,
            )
            .is_err()
        );
        assert!(
            game.process_action(
                &PlayerAction::Move(MoveAction::single_token(
                    99,
                    vec![HexDirection::East],
                )),
                rng,
            )
            .is_err()
        );
    }
}
