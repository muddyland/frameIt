//! What a frame shows next: the rules from the legacy `main.py`
//! (`_select_pool_content`, `_pick_banner`, the pinned item, the now-playing
//! override and the duplicate guard), as pure functions. The queries and the
//! JSON around them are in [`crate::kiosk`].

/// A second `next` this soon after the first, with the same result, is the same
/// showing: a kiosk that hits an unplayable video can ask twice within
/// milliseconds. Times are whole seconds, so the window is 1 to 2 s wide.
const DUPLICATE_SECONDS: i64 = 2;

/// Legacy's fallback for an unset `now_playing_stale_seconds`.
const DEFAULT_STALE_SECONDS: i64 = 120;

/// The only randomness here, so a test can script it.
pub trait Rng {
    /// A number in `0..n`; `n` is at least 1.
    fn below(&mut self, n: usize) -> usize;
}

/// The OS random source. Nothing here is a secret, it just saves a dependency.
pub struct OsRng;

impl Rng for OsRng {
    fn below(&mut self, n: usize) -> usize {
        let r = getrandom::u64().expect("the OS random source failed");
        // Scales instead of taking a remainder; the bias is about n / 2^64.
        ((u128::from(r) * n as u128) >> 64) as usize
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Poster,
    Trailer,
}

impl Kind {
    /// As stored in `frame_log.content_type` and `frame.pinned_type`.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Poster => "poster",
            Kind::Trailer => "trailer",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Kind::Poster, Kind::Trailer]
            .into_iter()
            .find(|k| k.as_str() == s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Content {
    pub kind: Kind,
    pub id: i64,
}

impl Content {
    pub fn poster(id: i64) -> Self {
        let kind = Kind::Poster;
        Self { kind, id }
    }

    pub fn trailer(id: i64) -> Self {
        let kind = Kind::Trailer;
        Self { kind, id }
    }
}

/// The active library, in display order.
#[derive(Debug, Clone, Copy)]
pub struct Library<'a> {
    pub posters: &'a [i64],
    pub trailers: &'a [i64],
}

impl Library<'_> {
    fn contains(&self, c: Content) -> bool {
        match c.kind {
            Kind::Poster => self.posters.contains(&c.id),
            Kind::Trailer => self.trailers.contains(&c.id),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Order {
    Sequential,
    Random {
        /// How often a trailer comes up. `None`: every item is as likely as
        /// any other.
        trailer_weight_percent: Option<i64>,
    },
}

/// The pinned item, or the next one from the pool when nothing is pinned or
/// the pinned item is gone or inactive. `last` is what the frame showed last.
/// `None`: the library is empty.
pub fn select(
    pinned: Option<Content>,
    library: Library<'_>,
    order: Order,
    last: Option<Content>,
    rng: &mut impl Rng,
) -> Option<Content> {
    pinned
        .filter(|c| library.contains(*c))
        .or_else(|| select_from_pool(library, order, last, rng))
}

fn select_from_pool(
    library: Library<'_>,
    order: Order,
    last: Option<Content>,
    rng: &mut impl Rng,
) -> Option<Content> {
    let posters: Vec<Content> = library
        .posters
        .iter()
        .copied()
        .map(Content::poster)
        .collect();
    let trailers: Vec<Content> = library
        .trailers
        .iter()
        .copied()
        .map(Content::trailer)
        .collect();
    let weight = match order {
        Order::Sequential => {
            let pool = [posters, trailers].concat();
            let after_last = last
                .and_then(|l| pool.iter().position(|c| *c == l))
                .map_or(0, |i| i + 1);
            return pool.get(after_last).or(pool.first()).copied();
        }
        Order::Random {
            trailer_weight_percent,
        } => trailer_weight_percent,
    };
    // Never the same poster twice in a row, unless it is the only one.
    // Trailers may repeat.
    let posters: Vec<Content> = if posters.len() > 1 {
        posters.into_iter().filter(|c| Some(*c) != last).collect()
    } else {
        posters
    };
    let from = match weight {
        Some(percent) if !posters.is_empty() && !trailers.is_empty() => {
            if (rng.below(100) as i64) < percent {
                trailers
            } else {
                posters
            }
        }
        _ => [posters, trailers].concat(),
    };
    pick(&from, rng)
}

fn pick<T: Copy>(from: &[T], rng: &mut impl Rng) -> Option<T> {
    if from.is_empty() {
        return None;
    }
    from.get(rng.below(from.len())).copied()
}

/// A random non-blank line of `options`, else `fallback`, else nothing.
pub fn pick_banner(options: Option<&str>, fallback: Option<&str>, rng: &mut impl Rng) -> String {
    // The line ends Python's splitlines() knows.
    let is_line_end = |c: char| {
        matches!(
            c,
            '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}'
                ..='\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}'
        )
    };
    let lines: Vec<&str> = options
        .unwrap_or_default()
        .split(is_line_end)
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    pick(&lines, rng)
        .or(fallback)
        .unwrap_or_default()
        .to_owned()
}

/// Whether showing `content` now repeats the log row (`last`, shown at that
/// time) rather than being a new one.
pub fn is_duplicate(last: Option<(Content, i64)>, content: Content, now: i64) -> bool {
    last.is_some_and(|(c, at)| c == content && now - at < DUPLICATE_SECONDS)
}

/// The parts of the now-playing row that decide whether it takes over.
#[derive(Debug, Clone, Copy)]
pub struct Playing<'a> {
    pub state: &'a str,
    pub title: Option<&'a str>,
    pub has_image: bool,
    pub updated_at: i64,
}

/// Whether now playing takes over a frame that opted in. Checked on every read,
/// so there is nothing to undo when it ends: an update that stops coming goes
/// stale by itself. Artwork isn't required (some players have none), but
/// without artwork or a title there is nothing to show.
pub fn now_playing_active(np: Playing<'_>, stale_seconds: i64, now: i64) -> bool {
    let stale_seconds = match stale_seconds {
        0 => DEFAULT_STALE_SECONDS,
        s => s,
    };
    (np.has_image || np.title.is_some_and(|t| !t.is_empty()))
        && matches!(np.state, "playing" | "paused")
        && now - np.updated_at <= stale_seconds
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers from a list, and checks the range it was asked for.
    struct Script<'a>(std::slice::Iter<'a, (usize, usize)>);

    impl<'a> Script<'a> {
        /// Pairs of (expected `n`, answer).
        fn new(calls: &'a [(usize, usize)]) -> Self {
            Self(calls.iter())
        }
    }

    impl Rng for Script<'_> {
        fn below(&mut self, n: usize) -> usize {
            let (expected, answer) = *self.0.next().expect("an unexpected random draw");
            assert_eq!(n, expected, "drawn from another range");
            answer
        }
    }

    impl Drop for Script<'_> {
        fn drop(&mut self) {
            if !std::thread::panicking() {
                assert_eq!(self.0.len(), 0, "a random draw is missing");
            }
        }
    }

    const P: fn(i64) -> Content = Content::poster;
    const T: fn(i64) -> Content = Content::trailer;

    #[test]
    fn sequential_order() {
        // Posters and trailers with the same id, to catch a mix-up.
        let (posters, trailers) = ([3, 1], [1, 2]);
        for (last, expected) in [
            (None, P(3)),
            (Some(P(3)), P(1)),
            (Some(P(1)), T(1)),
            (Some(T(1)), T(2)),
            (Some(T(2)), P(3)),  // wraps
            (Some(P(99)), P(3)), // deleted since: starts over
        ] {
            let library = Library {
                posters: &posters,
                trailers: &trailers,
            };
            let got = select(
                None,
                library,
                Order::Sequential,
                last,
                &mut Script::new(&[]),
            );
            assert_eq!(got, Some(expected), "after {last:?}");
        }
    }

    #[test]
    fn random_order() {
        struct Case {
            what: &'static str,
            posters: &'static [i64],
            trailers: &'static [i64],
            weight: Option<i64>,
            last: Option<Content>,
            draws: &'static [(usize, usize)],
            expected: Option<Content>,
        }
        let base = Case {
            what: "",
            posters: &[1, 2, 3],
            trailers: &[7, 8],
            weight: None,
            last: None,
            draws: &[],
            expected: None,
        };
        for c in [
            Case {
                what: "without a weight every item is one draw",
                draws: &[(5, 4)],
                expected: Some(T(8)),
                ..base
            },
            Case {
                what: "the last poster is left out",
                last: Some(P(2)),
                draws: &[(4, 1)],
                expected: Some(P(3)),
                ..base
            },
            Case {
                what: "a trailer may repeat",
                last: Some(T(7)),
                draws: &[(5, 3)],
                expected: Some(T(7)),
                ..base
            },
            Case {
                what: "a trailer's id doesn't exclude a poster",
                posters: &[7, 9],
                last: Some(T(7)),
                draws: &[(4, 0)],
                expected: Some(P(7)),
                ..base
            },
            Case {
                what: "the only poster repeats",
                posters: &[1],
                trailers: &[],
                last: Some(P(1)),
                draws: &[(1, 0)],
                expected: Some(P(1)),
                ..base
            },
            Case {
                what: "below the weight: a trailer",
                weight: Some(30),
                draws: &[(100, 29), (2, 0)],
                expected: Some(T(7)),
                ..base
            },
            Case {
                what: "at the weight: a poster, not the last one",
                weight: Some(30),
                last: Some(P(1)),
                draws: &[(100, 30), (2, 0)],
                expected: Some(P(2)),
                ..base
            },
            Case {
                what: "weight 0 is never a trailer",
                weight: Some(0),
                draws: &[(100, 0), (3, 2)],
                expected: Some(P(3)),
                ..base
            },
            Case {
                what: "weight 100 is always a trailer",
                weight: Some(100),
                draws: &[(100, 99), (2, 1)],
                expected: Some(T(8)),
                ..base
            },
            Case {
                what: "a weight means nothing without trailers",
                trailers: &[],
                weight: Some(100),
                draws: &[(3, 0)],
                expected: Some(P(1)),
                ..base
            },
            Case {
                what: "a weight means nothing without posters",
                posters: &[],
                weight: Some(0),
                draws: &[(2, 1)],
                expected: Some(T(8)),
                ..base
            },
            Case {
                what: "an empty library",
                posters: &[],
                trailers: &[],
                weight: Some(50),
                ..base
            },
        ] {
            let library = Library {
                posters: c.posters,
                trailers: c.trailers,
            };
            let order = Order::Random {
                trailer_weight_percent: c.weight,
            };
            let got = select(None, library, order, c.last, &mut Script::new(c.draws));
            assert_eq!(got, c.expected, "{}", c.what);
        }
    }

    #[test]
    fn a_pinned_item_wins_while_it_is_active() {
        let library = Library {
            posters: &[1],
            trailers: &[2],
        };
        for (pinned, expected) in [
            (Some(P(1)), P(1)),
            (Some(T(2)), T(2)),
            // Inactive or deleted, so not in the library: the pool decides.
            (Some(P(2)), P(1)),
            (Some(T(1)), P(1)),
            (None, P(1)),
        ] {
            let mut none = Script::new(&[]);
            let got = select(pinned, library, Order::Sequential, None, &mut none);
            assert_eq!(got, Some(expected), "{pinned:?}");
        }
    }

    #[test]
    fn banners() {
        for (options, fallback, draws, expected) in [
            (Some("A\nB\n\n  C  \r\n"), Some("x"), &[(3, 2)][..], "C"),
            (Some("A\rB\u{2028}C"), None, &[(3, 1)], "B"),
            (Some(" \n\t\n"), Some("Now Playing"), &[], "Now Playing"),
            (Some(""), Some("Now Playing"), &[], "Now Playing"),
            (None, Some(""), &[], ""),
            (None, None, &[], ""),
        ] {
            let got = pick_banner(options, fallback, &mut Script::new(draws));
            assert_eq!(got, expected, "{options:?}");
        }
    }

    #[test]
    fn duplicates() {
        for (last, now, expected) in [
            (None, 100, false),
            (Some((P(1), 100)), 100, true),
            (Some((P(1), 100)), 101, true),
            (Some((P(1), 100)), 102, false),
            (Some((T(1), 100)), 100, false),
            (Some((P(2), 100)), 100, false),
        ] {
            assert_eq!(is_duplicate(last, P(1), now), expected, "{last:?} at {now}");
        }
    }

    #[test]
    fn when_now_playing_takes_over() {
        let on = Playing {
            state: "playing",
            title: Some("Song"),
            has_image: true,
            updated_at: 1000,
        };
        let (untitled, artless) = (
            Playing { title: None, ..on },
            Playing {
                has_image: false,
                ..on
            },
        );
        let empty = Playing {
            title: Some(""),
            ..artless
        };
        let state = |state| Playing { state, ..on };
        for (np, stale, now, expected) in [
            (on, 120, 1000, true),
            (state("paused"), 120, 1000, true),
            (state("idle"), 120, 1000, false),
            (state("off"), 120, 1000, false),
            (untitled, 120, 1000, true),
            (artless, 120, 1000, true),
            (empty, 120, 1000, false),
            (on, 120, 1120, true),
            (on, 120, 1121, false),
            (on, 600, 1121, true),
            (on, 0, 1120, true),
            (on, 0, 1121, false),
        ] {
            let got = now_playing_active(np, stale, now);
            assert_eq!(got, expected, "{np:?}, stale after {stale}, at {now}");
        }
    }

    #[test]
    fn the_os_source_covers_the_range_and_stays_in_it() {
        let mut seen = [false; 5];
        for _ in 0..1000 {
            seen[OsRng.below(5)] = true;
        }
        assert_eq!(seen, [true; 5]);
        assert_eq!(OsRng.below(1), 0);
    }
}
