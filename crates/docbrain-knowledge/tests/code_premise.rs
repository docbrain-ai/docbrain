// SPDX-License-Identifier: MIT
//! A code premise's pair verdict, in the crate the edit hook, the pull-request check and the server's sweep share: a
//! pure function of the two line facts and the held state. A pair holds while both lines are there, or one is and it
//! has held; it is absent when neither is, or (never seen whole) when one is gone; an unread line is never clean.

use docbrain_knowledge::code_premise::{CodeFact, HeldState, PairFact, PairVerdict, pair_fact, pair_verdict};

const P: Option<CodeFact> = Some(CodeFact::Present);
const G: Option<CodeFact> = Some(CodeFact::Gone);
const U: Option<CodeFact> = Some(CodeFact::Unreadable);
const NO_ROW: Option<CodeFact> = None;

/// The pair table, all nine cells of two read rows, then every pair with a missing row. It moved here with
/// `pair_fact` from the server's sweep.
#[test]
fn pair_fact_is_the_spec_table() {
    use CodeFact::{Gone as Gn, Present as Pr, Unreadable as Un};
    let cells = [
        (Pr, Pr, PairFact::Present),
        (Pr, Gn, PairFact::OneGone { gone: 1 }),
        (Pr, Un, PairFact::Unreadable),
        (Gn, Pr, PairFact::OneGone { gone: 0 }),
        (Gn, Gn, PairFact::Gone),
        (Gn, Un, PairFact::Unreadable),
        (Un, Pr, PairFact::Unreadable),
        (Un, Gn, PairFact::Unreadable),
        (Un, Un, PairFact::Unreadable),
    ];
    for (first, second, want) in cells {
        assert_eq!(pair_fact(Some(first), Some(second)), Some(want), "{first:?} + {second:?}");
    }
    for other in [NO_ROW, P, G, U] {
        assert_eq!(pair_fact(None, other), None, "no first row, second {other:?}");
        assert_eq!(pair_fact(other, None), None, "first {other:?}, no second row");
    }
}

/// The table with its state column: every cell of two read lines, for a pair never seen whole and for one that has
/// held. One line gone holds only for a pair that has held, and names the gone line.
#[test]
fn pair_verdict_is_the_table_with_the_held_state() {
    use CodeFact::{Gone as Gn, Present as Pr, Unreadable as Un};
    use HeldState::{Dormant, HasHeld};
    let holds = PairVerdict::Holds { line_gone: None };
    let cells = [
        (Pr, Pr, Dormant, holds),
        (Pr, Pr, HasHeld, holds),
        (Pr, Gn, Dormant, PairVerdict::Absent),
        (Pr, Gn, HasHeld, PairVerdict::Holds { line_gone: Some(1) }),
        (Gn, Pr, Dormant, PairVerdict::Absent),
        (Gn, Pr, HasHeld, PairVerdict::Holds { line_gone: Some(0) }),
        (Gn, Gn, Dormant, PairVerdict::Absent),
        (Gn, Gn, HasHeld, PairVerdict::Absent),
        (Pr, Un, Dormant, PairVerdict::NotChecked),
        (Pr, Un, HasHeld, PairVerdict::NotChecked),
        (Gn, Un, Dormant, PairVerdict::NotChecked),
        (Gn, Un, HasHeld, PairVerdict::NotChecked),
        (Un, Pr, Dormant, PairVerdict::NotChecked),
        (Un, Pr, HasHeld, PairVerdict::NotChecked),
        (Un, Gn, Dormant, PairVerdict::NotChecked),
        (Un, Gn, HasHeld, PairVerdict::NotChecked),
        (Un, Un, Dormant, PairVerdict::NotChecked),
        (Un, Un, HasHeld, PairVerdict::NotChecked),
    ];
    for (first, second, held, want) in cells {
        assert_eq!(pair_verdict(first, second, held), want, "{first:?} + {second:?}, {held:?}");
        let fact = pair_fact(Some(first), Some(second)).expect("two rows are a fact");
        assert_eq!(fact.verdict(held), want, "the fact's verdict is the pair's: {first:?} + {second:?}, {held:?}");
    }
}

/// The held state decides only one line gone: with both there, both gone or a line unread, it changes nothing.
#[test]
fn the_held_state_decides_only_one_line_gone() {
    let facts = [CodeFact::Present, CodeFact::Gone, CodeFact::Unreadable];
    for first in facts {
        for second in facts {
            let (dormant, held) = (pair_verdict(first, second, HeldState::Dormant), pair_verdict(first, second, HeldState::HasHeld));
            let one_gone = matches!(pair_fact(Some(first), Some(second)), Some(PairFact::OneGone { .. }));
            assert_eq!(dormant != held, one_gone, "{first:?} + {second:?}: {dormant:?} / {held:?}");
        }
    }
}

/// A line fact's stored spelling round-trips, and a spelling the store's CHECK does not know is an error naming it.
#[test]
fn a_code_fact_round_trips_its_stored_spelling() {
    for fact in [CodeFact::Present, CodeFact::Gone, CodeFact::Unreadable] {
        assert_eq!(CodeFact::try_from(fact.as_str()), Ok(fact));
    }
    assert_eq!(
        [CodeFact::Present.as_str(), CodeFact::Gone.as_str(), CodeFact::Unreadable.as_str()],
        ["present", "gone", "unreadable"]
    );
    let err = CodeFact::try_from("Present").expect_err("the spelling is exact");
    assert_eq!(err.to_string(), "unknown code fact \"Present\"");
}
