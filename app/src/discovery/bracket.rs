//! Movie knockout bracket pairing and pool selection for Discovery.
use super::{Filters, Position, Shelf};
use std::collections::{HashMap, HashSet, VecDeque};

const UNDO_CAP: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ShowdownScope {
    All,
    Library,
    Watchlist,
}

pub(super) fn pool_for_scope(
    rows: &[Shelf],
    filters: &Filters,
    scope: ShowdownScope,
    watchlist: &crate::watchlist::Watchlist,
) -> Vec<Position> {
    let mut choices = pool(rows, filters, scope == ShowdownScope::Library);
    if scope == ShowdownScope::Watchlist {
        choices.retain(|&(i, j)| {
            let entry = &rows[i].entries[j];
            watchlist.contains_tmdb(entry.item.credit.tmdb, false)
                || entry
                    .owned
                    .as_ref()
                    .is_some_and(|(_, movie)| watchlist.contains_movie(movie))
        });
    }
    choices
}

pub(super) fn pool(rows: &[Shelf], filters: &Filters, playable_only: bool) -> Vec<Position> {
    let mut seen: HashMap<super::Key, (usize, bool)> = HashMap::new();
    let mut choices = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        for (j, entry) in row.entries.iter().enumerate() {
            if entry.item.credit.tv
                || !filters.accepts(&entry.item)
                || !entry.available(&filters.availability)
            {
                continue;
            }
            let owned = entry
                .owned
                .as_ref()
                .is_some_and(|(_, movie)| !movie.series && !movie.is_episode());
            let key = entry.key();
            if let Some((slot, was_owned)) = seen.get_mut(&key) {
                if !*was_owned && owned {
                    choices[*slot] = (i, j);
                    *was_owned = true;
                }
            } else {
                seen.insert(key, (choices.len(), owned));
                choices.push((i, j));
            }
        }
    }
    // Apply the scope after deduplication so an owned duplicate retains
    // the first occurrence's position in both versions of the pool.
    if playable_only {
        choices.retain(|&(i, j)| seen[&rows[i].entries[j].key()].1);
    }
    choices
}

#[derive(Clone, Debug)]
struct Snapshot {
    queue: VecDeque<Position>,
    defeated: Vec<Position>,
}

#[derive(Clone, Debug)]
pub(super) struct Bracket {
    contenders: Vec<Position>,
    queue: VecDeque<Position>,
    defeated: Vec<Position>,
    total: usize,
    history: VecDeque<Snapshot>,
}

impl Bracket {
    pub(super) fn new(pool: Vec<Position>, limit: usize) -> Option<Self> {
        let mut seen = HashSet::with_capacity(pool.len());
        let mut contenders: Vec<Position> =
            pool.into_iter().filter(|pos| seen.insert(*pos)).collect();
        let count = contenders.len().min(limit);
        if count < 2 {
            return None;
        }
        for i in 0..count {
            let span = contenders.len() - i;
            if span > 1 {
                let offset = random_index(span);
                contenders.swap(i, i + offset);
            }
        }
        contenders.truncate(count);
        Some(Self {
            queue: VecDeque::from(contenders.clone()),
            contenders,
            defeated: Vec::with_capacity(count - 1),
            total: count - 1,
            history: VecDeque::new(),
        })
    }

    pub(super) fn contenders(&self) -> &[Position] {
        &self.contenders
    }

    pub(super) fn defeated(&self) -> &[Position] {
        &self.defeated
    }

    pub(super) fn pair(&self) -> Option<[Position; 2]> {
        if self.queue.len() < 2 {
            return None;
        }
        Some([self.queue[0], self.queue[1]])
    }

    pub(super) fn pick(&mut self, position: Position) {
        let Some([left, right]) = self.pair() else {
            return;
        };
        if position != left && position != right {
            return;
        }
        if self.history.len() == UNDO_CAP {
            self.history.pop_front();
        }
        self.history.push_back(Snapshot {
            queue: self.queue.clone(),
            defeated: self.defeated.clone(),
        });
        let loser = if position == left { right } else { left };
        self.defeated.push(loser);
        self.queue.pop_front();
        self.queue.pop_front();
        self.queue.push_back(position);
    }

    pub(super) fn winner(&self) -> Option<Position> {
        (self.queue.len() == 1).then(|| self.queue[0])
    }

    pub(super) fn undo(&mut self) {
        if let Some(previous) = self.history.pop_back() {
            self.queue = previous.queue;
            self.defeated = previous.defeated;
        }
    }

    pub(super) fn can_undo(&self) -> bool {
        !self.history.is_empty()
    }

    pub(super) fn remaining(&self) -> usize {
        self.queue.len().saturating_sub(1)
    }

    pub(super) fn total(&self) -> usize {
        self.total
    }

    pub(super) fn completed(&self) -> usize {
        self.total.saturating_sub(self.remaining())
    }

    pub(super) fn round_label(&self) -> &'static str {
        let remaining = self.remaining();
        if remaining <= 1 {
            "FINAL SHOWDOWN"
        } else if remaining <= 3 && self.total >= 3 {
            "SEMIFINAL"
        } else if self.total >= 5 {
            "QUARTERFINAL"
        } else {
            "ROUND 1"
        }
    }
}

fn random_index(len: usize) -> usize {
    debug_assert!(len > 0);
    let b = uuid::Uuid::new_v4().into_bytes();
    let bits = u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[7], b[9]]);
    ((u128::from(bits) * len as u128) >> 64) as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        jellyfin::Movie,
        seerr::{Credit, discovery::Item},
    };
    use std::sync::Arc;

    fn owned_movie(tmdb: u64, series: bool) -> (usize, Arc<Movie>) {
        let kind = if series { "Series" } else { "Movie" };
        let movie = Movie::parse(
            &serde_json::json!({
                "Id": format!("jf-{tmdb}"),
                "Type": kind,
                "Name": format!("Title {tmdb}"),
                "ProviderIds": { "Tmdb": tmdb.to_string() },
            }),
            "test",
        )
        .unwrap();
        (0, Arc::new(movie))
    }

    fn entry(
        tmdb: u64,
        tv: bool,
        score: Option<f64>,
        genres: Vec<u32>,
        owned: Option<(usize, Arc<Movie>)>,
        checked: bool,
        status: Option<&str>,
    ) -> super::super::Entry {
        let credit = Credit {
            tmdb,
            tv,
            score,
            title: format!("Title {tmdb}"),
            date: "2025".into(),
            poster: String::new(),
            overview: String::new(),
            acting: false,
            crew: false,
            role: String::new(),
            crew_role: String::new(),
        };
        let item = Item {
            credit,
            genres,
            language: "en".into(),
            popularity: 0.,
            backdrop: String::new(),
            votes: 0,
            status: status.map(str::to_owned),
            person: false,
        };
        super::super::Entry {
            item,
            owned,
            checked,
        }
    }

    #[test]
    fn pool_respects_filters_excludes_tv_and_requires_verified_owned_when_playable_only() {
        let mut filters = Filters {
            rating: Some(750),
            ..Filters::default()
        };
        filters.genres[10] = super::super::genre::Choice::Must;
        let mut shelf = Shelf::empty("Results");
        shelf.entries = vec![
            entry(1, false, Some(7.5), vec![27], None, true, None),
            entry(2, false, Some(9.0), vec![18], None, true, None),
            entry(3, true, Some(9.0), vec![27], None, true, None),
            entry(
                4,
                false,
                Some(8.0),
                vec![27],
                Some(owned_movie(4, false)),
                true,
                None,
            ),
            entry(
                5,
                false,
                Some(8.5),
                vec![27],
                None,
                false,
                Some("Available"),
            ),
            entry(
                6,
                false,
                Some(8.5),
                vec![27],
                Some(owned_movie(6, true)),
                true,
                None,
            ),
            entry(7, false, Some(8.2), vec![27], None, true, None),
        ];
        let rows = [shelf];
        assert_eq!(
            pool(&rows, &filters, false),
            vec![(0, 3), (0, 4), (0, 5), (0, 6)]
        );
        assert_eq!(pool(&rows, &filters, true), vec![(0, 3)]);

        filters.availability = "owned".into();
        assert_eq!(pool(&rows, &filters, false), vec![(0, 3), (0, 5)]);
        assert_eq!(pool(&rows, &filters, true), vec![(0, 3)]);

        filters.availability.clear();
        filters.kind = "tv".into();
        assert!(pool(&rows, &filters, false).is_empty());
    }

    #[test]
    fn pool_dedups_and_prefers_owned_occurrence() {
        let mut first = Shelf::empty("Trending Now");
        first.entries = vec![
            entry(10, false, Some(8.0), vec![27], None, true, None),
            entry(
                11,
                false,
                Some(8.0),
                vec![27],
                Some(owned_movie(11, false)),
                true,
                None,
            ),
            entry(12, false, Some(8.0), vec![27], None, true, None),
            entry(13, false, Some(8.0), vec![27], None, true, None),
        ];
        let mut second = Shelf::empty("Available in Your Library");
        second.entries = vec![
            entry(
                10,
                false,
                Some(8.0),
                vec![27],
                Some(owned_movie(10, false)),
                true,
                None,
            ),
            entry(11, false, Some(8.0), vec![27], None, true, None),
            entry(
                11,
                false,
                Some(8.0),
                vec![27],
                Some(owned_movie(11, false)),
                true,
                None,
            ),
            entry(12, false, Some(8.0), vec![27], None, true, None),
            entry(
                13,
                false,
                Some(8.0),
                vec![18],
                Some(owned_movie(13, false)),
                true,
                None,
            ),
        ];
        let rows = [first, second];
        let default_filters = Filters::default();
        assert_eq!(
            pool(&rows, &default_filters, false),
            vec![(1, 0), (0, 1), (0, 2), (1, 4)]
        );
        assert_eq!(
            pool(&rows, &default_filters, true),
            vec![(1, 0), (0, 1), (1, 4)]
        );

        let mut horror = Filters::default();
        horror.genres[10] = super::super::genre::Choice::Must;
        assert_eq!(
            pool(&rows, &horror, false),
            vec![(1, 0), (0, 1), (0, 2), (0, 3)]
        );
    }

    #[test]
    fn bracket_rejects_under_two_and_dedups_positions() {
        assert!(Bracket::new(vec![], 8).is_none());
        assert!(Bracket::new(vec![(0, 0)], 8).is_none());
        assert!(Bracket::new(vec![(0, 0), (0, 1)], 0).is_none());
        assert!(Bracket::new(vec![(0, 0), (0, 1)], 1).is_none());
        assert!(Bracket::new(vec![(0, 0), (0, 0)], 8).is_none());

        let bracket = Bracket::new(vec![(0, 0), (0, 0), (0, 1)], 8).unwrap();
        assert_eq!(bracket.total(), 1);
        assert_eq!(bracket.remaining(), 1);
        let [left, right] = bracket.pair().unwrap();
        assert_ne!(left, right);
    }

    #[test]
    fn bracket_samples_without_replacement_up_to_limit() {
        let positions: Vec<Position> = (0..12).map(|j| (0, j)).collect();
        let allowed: HashSet<Position> = positions.iter().copied().collect();
        let mut openings = HashSet::new();

        for _ in 0..32 {
            let mut bracket = Bracket::new(positions.clone(), 5).unwrap();
            assert_eq!(bracket.total(), 4);
            assert_eq!(bracket.remaining(), 4);
            openings.insert(bracket.pair().unwrap());

            let mut seen = HashSet::new();
            while let Some([left, right]) = bracket.pair() {
                assert_ne!(left, right);
                assert!(allowed.contains(&left));
                assert!(allowed.contains(&right));
                seen.insert(left);
                seen.insert(right);
                bracket.pick(left);
            }
            assert_eq!(seen.len(), 5);
            assert!(seen.contains(&bracket.winner().unwrap()));
        }
        assert!(openings.len() > 1);
    }

    #[test]
    fn bracket_handles_even_and_odd_sizes_with_fair_byes() {
        for size in 2..=15 {
            let positions: Vec<Position> = (0..size).map(|j| (0, j)).collect();
            let bracket = Bracket::new(positions.clone(), size).unwrap();
            assert_eq!(bracket.total(), size - 1);
            assert_eq!(bracket.remaining(), size - 1);

            let min_depth = size.ilog2() as usize;
            let expected_deep = 2 * (size - (1 << min_depth));
            let expected_shallow = size - expected_deep;
            let mut deep = 0;
            let mut shallow = 0;

            for &target in &positions {
                let mut run = bracket.clone();
                let mut wins = 0;
                let mut expected_remaining = size - 1;
                while let Some([left, right]) = run.pair() {
                    assert_eq!(run.remaining(), expected_remaining);
                    assert!(run.winner().is_none());
                    let choice = if left == target || right == target {
                        wins += 1;
                        target
                    } else {
                        left
                    };
                    run.pick(choice);
                    expected_remaining -= 1;
                }
                assert_eq!(expected_remaining, 0);
                assert_eq!(run.remaining(), 0);
                assert_eq!(run.winner(), Some(target));
                if wins == min_depth {
                    shallow += 1;
                } else if wins == min_depth + 1 {
                    deep += 1;
                } else {
                    panic!("unfair bye depth {wins} for size {size}");
                }
            }
            assert_eq!(deep, expected_deep);
            assert_eq!(shallow, expected_shallow);
        }
    }

    #[test]
    fn bracket_ignores_invalid_picks_and_supports_capped_undo() {
        let positions: Vec<Position> = (0..5).map(|j| (0, j)).collect();
        let mut bracket = Bracket::new(positions, 5).unwrap();
        let first_pair = bracket.pair().unwrap();

        assert!(!bracket.can_undo());
        bracket.undo();
        assert_eq!(bracket.pair(), Some(first_pair));

        bracket.pick((9, 9));
        assert_eq!(bracket.pair(), Some(first_pair));
        assert_eq!(bracket.remaining(), 4);
        assert!(!bracket.can_undo());

        while let Some([left, _]) = bracket.pair() {
            bracket.pick(left);
        }
        let first_winner = bracket.winner().unwrap();
        assert_eq!(bracket.remaining(), 0);
        assert!(bracket.can_undo());

        bracket.pick(first_winner);
        bracket.pick((9, 9));
        assert_eq!(bracket.winner(), Some(first_winner));

        bracket.undo();
        assert!(bracket.winner().is_none());
        assert_eq!(bracket.remaining(), 1);
        let [final_left, final_right] = bracket.pair().unwrap();
        let other = if final_left == first_winner {
            final_right
        } else {
            final_left
        };
        bracket.pick(other);
        assert_eq!(bracket.winner(), Some(other));

        let mut steps = 0;
        while bracket.can_undo() {
            bracket.undo();
            steps += 1;
        }
        assert_eq!(steps, 4);
        assert_eq!(bracket.pair(), Some(first_pair));
        assert_eq!(bracket.remaining(), 4);

        let large: Vec<Position> = (0..UNDO_CAP + 10).map(|j| (0, j)).collect();
        let mut capped = Bracket::new(large, UNDO_CAP + 10).unwrap();
        while let Some([left, _]) = capped.pair() {
            capped.pick(left);
        }
        assert!(capped.winner().is_some());
        let mut undone = 0;
        while capped.can_undo() {
            capped.undo();
            undone += 1;
        }
        assert_eq!(undone, UNDO_CAP);
        assert_eq!(capped.remaining(), UNDO_CAP);
        assert!(capped.winner().is_none());
        capped.undo();
        assert_eq!(capped.remaining(), UNDO_CAP);
    }

    #[test]
    fn watchlist_scope_filters_showdown_pool() {
        let shelf = super::super::Shelf {
            name: "Trending".into(),
            entries: vec![
                entry(101, false, Some(7.5), vec![], None, true, None),
                entry(
                    202,
                    false,
                    Some(8.0),
                    vec![],
                    Some(owned_movie(202, false)),
                    true,
                    None,
                ),
                entry(303, false, Some(7.8), vec![], None, true, None),
            ],
            ..Default::default()
        };
        let mut wl = crate::watchlist::Watchlist::open(None);
        wl.toggle(crate::watchlist::WatchlistEntry::from_tmdb(
            101,
            false,
            "Title 101".into(),
        ))
        .unwrap();
        wl.toggle(crate::watchlist::WatchlistEntry::from_tmdb(
            303,
            false,
            "Title 303".into(),
        ))
        .unwrap();
        let rows = [shelf];
        let filters = Filters::default();
        assert_eq!(
            pool_for_scope(&rows, &filters, ShowdownScope::Watchlist, &wl),
            vec![(0, 0), (0, 2)]
        );
        assert_eq!(
            pool_for_scope(&rows, &filters, ShowdownScope::Library, &wl),
            vec![(0, 1)]
        );
    }

    #[test]
    fn bracket_tracks_contenders_defeated_and_round_labels_across_undo() {
        let positions: Vec<Position> = (0..8).map(|j| (0, j)).collect();
        let mut bracket = Bracket::new(positions, 8).unwrap();
        assert_eq!(bracket.contenders().len(), 8);
        assert!(bracket.defeated().is_empty());
        assert_eq!(bracket.completed(), 0);
        assert_eq!(bracket.round_label(), "QUARTERFINAL");

        let [first_l, first_r] = bracket.pair().unwrap();
        assert_eq!(bracket.contenders()[0], first_l);
        assert_eq!(bracket.contenders()[1], first_r);

        let mut expected_defeated = Vec::new();
        for step in 0..7 {
            let [left, right] = bracket.pair().unwrap();
            let expected_label = match step {
                0..=3 => "QUARTERFINAL",
                4..=5 => "SEMIFINAL",
                _ => "FINAL SHOWDOWN",
            };
            assert_eq!(bracket.round_label(), expected_label);
            assert_eq!(bracket.completed(), step);
            bracket.pick(left);
            expected_defeated.push(right);
            assert_eq!(bracket.defeated(), expected_defeated.as_slice());
        }

        let winner = bracket.winner().unwrap();
        assert_eq!(bracket.completed(), 7);
        assert!(!bracket.defeated().contains(&winner));
        assert_eq!(bracket.defeated().len(), 7);

        bracket.undo();
        assert!(bracket.winner().is_none());
        assert_eq!(bracket.round_label(), "FINAL SHOWDOWN");
        assert_eq!(bracket.defeated().len(), 6);
        assert_eq!(bracket.defeated(), &expected_defeated[..6]);
    }
}
