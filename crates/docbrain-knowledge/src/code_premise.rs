// SPDX-License-Identifier: MIT
//! The compare of a `code` premise: two lines of code from one repository, and whether they still hold. The edit
//! hook, the pull-request check and the server's sweep all judge a code line with this one implementation; the server
//! keeps its database read and its secret filter, and file content never leaves the machine that reads it.
//!
//! A `code` premise names two lines, one per row of its expression:
//!
//! ```text
//! github:acme/widgets:src/lib.rs#let x = 1;
//! github:acme/widgets:src/lib.rs#let y = 2;
//! ```
//!
//! Each row is `<repository>:<path>#<text>`, split on the first `#` and the part before it on its second
//! `:`. The repository goes through [`docbrain_evidence::repo::name`], the only repository parser, and is
//! stored canonical. The two lines are stored sorted, so one pair has one stored form whatever order it
//! was written in.
//!
//! [`normalise`] and [`contains`] are the line compare, ported character by character from a Python reference
//! compare and held to it by a differential test. One deliberate difference: the word class is Rust's
//! `char::is_alphanumeric` or `_`, a superset of the reference's Python `\w` (see [`is_word`]), so the Rust is
//! stricter at a match edge.
//!
//! [`pair_verdict`] is the pair's verdict from what one reading found for each line ([`CodeFact`]) and whether the
//! premise has held ([`HeldState`]): it holds while both lines are there, or one is and it has held; it is absent when
//! neither is, or, never seen whole, when one is gone; a line that could not be read gives no verdict.

use docbrain_evidence::repo::{self, Form};
use sha2::{Digest, Sha256};

/// The version of this module's compare, which a premise's status comes from. The server's reply echoes it, and a
/// client on another version shows "DocBrain not checked". The server and the client share this one constant.
pub const COMPARE_VERSION: u32 = 1;

/// The longest expression, in bytes, for the whole pair: the create route's byte limit
/// (`routes/fragments.rs:207`). The store's CHECK counts characters (`premises/extract.rs:199-200`).
pub const MAX_EXPRESSION_BYTES: usize = 2048;

/// Why an expression is not a `code` premise. See [`CodePair::parse`] for the order they are
/// checked in, which gives one expression one answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeRefusal {
    /// Over [`MAX_EXPRESSION_BYTES`].
    TooLong,
    /// Not exactly two non-empty lines (one trailing newline is allowed).
    NotTwoLines,
    /// A line with no `#`, or nothing after it.
    NoText,
    /// A line whose repository is not a `github:owner/repo` or `gitlab:group/…/project` name.
    NotARepository,
    /// A path that is empty, absolute, holds a `..` segment or a NUL.
    BadPath,
    /// A `\r` that is not half of a `\r\n`. `\r\n` between the lines is folded to `\n`; any other `\r`
    /// reads as a line break inside a text, and a text holding one is refused.
    MultiLine,
    /// A text with no letter or digit.
    NoWord,
    /// The two lines name two repositories.
    TwoRepositories,
    /// The two texts are equal once normalised, or one holds the other.
    OneInsideTheOther,
}

/// One parsed line of a `code` premise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeLine {
    repository: String,
    path: String,
    text: String,
}

impl CodeLine {
    /// The canonical repository name, e.g. `github:acme/widgets`.
    pub fn repository(&self) -> &str {
        &self.repository
    }

    /// The repository-relative path, as written.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The text, as written: untrimmed and unnormalised.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The line's stored form, `{repository}:{path}#{text}`.
    pub fn to_line(&self) -> String {
        format!("{}:{}#{}", self.repository, self.path, self.text)
    }

    /// Lower-case hex sha256 of [`CodeLine::to_line`]: the `expression_hash` of this one line.
    pub fn hash(&self) -> String {
        hex::encode(Sha256::digest(self.to_line().as_bytes()))
    }
}

/// A `code` premise: two different lines of one repository, sorted by [`CodeLine::to_line`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodePair {
    lines: [CodeLine; 2],
}

impl CodePair {
    /// Parse an expression of two lines.
    ///
    /// Every `\r\n` is folded to `\n` (after the `TooLong` check, on the bytes as sent), then one trailing
    /// `\n` is dropped. The refusals are checked in this order: `TooLong` (bytes, before
    /// anything else), `MultiLine`, `NotTwoLines`; then each line, first line first: `NoText`,
    /// `NotARepository`, `BadPath`, `NoWord`; then the pair: `TwoRepositories`, `OneInsideTheOther`.
    pub fn parse(expression: &str) -> Result<CodePair, CodeRefusal> {
        if expression.len() > MAX_EXPRESSION_BYTES {
            return Err(CodeRefusal::TooLong);
        }
        // A CRLF client's line ending is a separator, so the stored form never holds `\r`.
        let folded = expression.replace("\r\n", "\n");
        let body = folded.strip_suffix('\n').unwrap_or(&folded);
        if body.contains('\r') {
            return Err(CodeRefusal::MultiLine);
        }
        let mut rows = body.split('\n');
        let (Some(first), Some(second), None) = (rows.next(), rows.next(), rows.next()) else {
            return Err(CodeRefusal::NotTwoLines);
        };
        if first.is_empty() || second.is_empty() {
            return Err(CodeRefusal::NotTwoLines);
        }
        let first = parse_line(first)?;
        let second = parse_line(second)?;
        let lines = if second.to_line() < first.to_line() { [second, first] } else { [first, second] };
        let [a, b] = &lines;
        if a.repository != b.repository {
            return Err(CodeRefusal::TwoRepositories);
        }
        if normalise(&a.text) == normalise(&b.text) || contains(&a.text, &b.text) || contains(&b.text, &a.text) {
            return Err(CodeRefusal::OneInsideTheOther);
        }
        Ok(CodePair { lines })
    }

    /// The two lines, sorted: the first's [`CodeLine::to_line`] is less than the second's.
    pub fn lines(&self) -> [&CodeLine; 2] {
        [&self.lines[0], &self.lines[1]]
    }

    /// The repository both lines name, canonical.
    pub fn repository(&self) -> &str {
        self.lines[0].repository()
    }

    /// The stored form: the sorted lines joined by `\n`.
    pub fn expression(&self) -> String {
        format!("{}\n{}", self.lines[0].to_line(), self.lines[1].to_line())
    }
}

/// One row of the expression, already free of `\n` and `\r`.
fn parse_line(row: &str) -> Result<CodeLine, CodeRefusal> {
    let Some((left, text)) = row.split_once('#') else {
        return Err(CodeRefusal::NoText);
    };
    if text.is_empty() {
        return Err(CodeRefusal::NoText);
    }
    // The first `:` belongs to the forge prefix (`github:`), the second ends the repository.
    let Some((forge, rest)) = left.split_once(':') else {
        return Err(CodeRefusal::NotARepository);
    };
    let Some((name, path)) = rest.split_once(':') else {
        return Err(CodeRefusal::NotARepository);
    };
    let repository = repository(&format!("{forge}:{name}")).ok_or(CodeRefusal::NotARepository)?;
    // A path that no listing can hold is refused here rather than stored as a watch that never
    // reads: `..`, an empty segment (`a//b`, a trailing `/`), a `.` segment, surrounding whitespace.
    let unreadable = path.split('/').any(|segment| matches!(segment, "" | "." | ".."));
    if path.is_empty() || path.starts_with('/') || unreadable || path.trim() != path || path.contains('\0') {
        return Err(CodeRefusal::BadPath);
    }
    if !text.chars().any(char::is_alphanumeric) {
        return Err(CodeRefusal::NoWord);
    }
    Ok(CodeLine { repository, path: path.to_string(), text: text.to_string() })
}

/// The canonical name of a repository written as a name.
///
/// `repo::name` also reads a name out of a clone URL, an scp remote or `github:o/r?x` (it cuts at
/// the `?`). A premise names the repository itself, so the name must be what was written, up to
/// ASCII case, surrounding whitespace and trailing slashes.
fn repository(written: &str) -> Option<String> {
    let canonical = repo::name(written, &[], Form::Typed).ok()?.to_string();
    canonical.eq_ignore_ascii_case(written.trim().trim_end_matches('/')).then_some(canonical)
}

/// A word character: a letter or digit of any script, or `_`. The class is Rust's
/// `char::is_alphanumeric` or `_`, a deliberate superset of the reference's Python `\w` (it also counts
/// Other_Alphabetic marks such as Indic vowel signs), so the Rust is stricter at a match edge than the
/// Python was.
fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The reference's whitespace: Python's `\s`, which is Unicode `White_Space` plus the four ASCII
/// information separators U+001C to U+001F.
fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// The compare's normal form, in the run's order: whitespace, then quotes, then commas. Idempotent.
///
/// - A run of whitespace becomes one space between two word characters, and nothing elsewhere.
/// - `'` and `` ` `` become `"`.
/// - A run of commas before `)`, `]`, `}` or at the end of the text is dropped.
///
/// No Unicode normalisation: a composed and a decomposed `é` stay different.
pub fn normalise(text: &str) -> String {
    let spaced = fold_whitespace(text);
    let quoted: String = spaced.chars().map(|c| if c == '\'' || c == '`' { '"' } else { c }).collect();
    drop_closing_commas(&quoted)
}

fn fold_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut before: Option<char> = None;
    while let Some(c) = chars.next() {
        if is_space(c) {
            while chars.next_if(|&n| is_space(n)).is_some() {}
            if before.is_some_and(is_word) && chars.peek().copied().is_some_and(is_word) {
                out.push(' ');
            }
        } else {
            out.push(c);
            before = Some(c);
        }
    }
    out
}

fn drop_closing_commas(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != ',' {
            out.push(c);
            continue;
        }
        let mut run = 1;
        while chars.next_if_eq(&',').is_some() {
            run += 1;
        }
        if !matches!(chars.peek(), None | Some(')' | ']' | '}')) {
            out.extend(std::iter::repeat_n(',', run));
        }
    }
    out
}

/// Does `haystack` (a whole file) hold `line_text`, once both are [`normalise`]d, at a position where
/// the match runs on into no word character at either end? A line with nothing left once normalised
/// is in no file.
pub fn contains(haystack: &str, line_text: &str) -> bool {
    normalised_contains(&normalise(haystack), line_text)
}

/// [`contains`] for a haystack already through [`normalise`]: only the needle is normalised here, so a
/// caller testing many lines against one file normalises the file once.
pub fn normalised_contains(haystack_normalised: &str, line_text: &str) -> bool {
    let text = haystack_normalised;
    let span = normalise(line_text);
    let (Some(first), Some(last)) = (span.chars().next(), span.chars().next_back()) else {
        return false;
    };
    let mut from = 0;
    while let Some(i) = text.get(from..).and_then(|rest| rest.find(span.as_str())).map(|at| from + at) {
        let before = text.get(..i).and_then(|t| t.chars().next_back());
        let after = text.get(i + span.len()..).and_then(|t| t.chars().next());
        let left = !(is_word(first) && before.is_some_and(is_word));
        let right = !(is_word(last) && after.is_some_and(is_word));
        if left && right {
            return true;
        }
        from = i + first.len_utf8();
    }
    false
}


/// What one reading says about one line. `Unreadable`: the reading could not be had for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeFact {
    /// The reading holds the line.
    Present,
    /// The reading was had and does not hold the line.
    Gone,
    /// The reading could not be had for this line.
    Unreadable,
}

impl CodeFact {
    /// The stored spelling, the one the server's table CHECK allows.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Present => "present",
            Self::Gone => "gone",
            Self::Unreadable => "unreadable",
        }
    }
}

/// A stored spelling [`CodeFact`] does not know: an error at the read, never a fourth silent case.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown code fact {0:?}")]
pub struct UnknownCodeFact(pub String);

impl TryFrom<&str> for CodeFact {
    type Error = UnknownCodeFact;
    fn try_from(s: &str) -> Result<Self, Self::Error> {
        match s {
            "present" => Ok(Self::Present),
            "gone" => Ok(Self::Gone),
            "unreadable" => Ok(Self::Unreadable),
            other => Err(UnknownCodeFact(other.to_string())),
        }
    }
}

/// One reading's two lines for a pair, read as one fact (the pair table, before the held state applies).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairFact {
    /// Both lines are there.
    Present,
    /// Both lines are gone.
    Gone,
    /// At least one line could not be read: the reading says nothing about the pair.
    Unreadable,
    /// One line there, one gone; `gone` is the gone line's index in the stored order (0 or 1).
    OneGone { gone: u8 },
}

impl PairFact {
    /// The table: an unreadable line makes the pair unreadable, two present lines present, two gone lines gone, and
    /// one of each `OneGone`.
    pub fn of(first: CodeFact, second: CodeFact) -> PairFact {
        use CodeFact::{Gone, Present, Unreadable};
        match (first, second) {
            (Unreadable, _) | (_, Unreadable) => PairFact::Unreadable,
            (Present, Present) => PairFact::Present,
            (Gone, Gone) => PairFact::Gone,
            (Present, Gone) => PairFact::OneGone { gone: 1 },
            (Gone, Present) => PairFact::OneGone { gone: 0 },
        }
    }

    /// The fact with the state column applied: see [`PairVerdict`].
    pub fn verdict(self, held: HeldState) -> PairVerdict {
        match (self, held) {
            (PairFact::Present, _) => PairVerdict::Holds { line_gone: None },
            (PairFact::OneGone { gone }, HeldState::HasHeld) => PairVerdict::Holds { line_gone: Some(gone) },
            (PairFact::OneGone { .. }, HeldState::Dormant) | (PairFact::Gone, _) => PairVerdict::Absent,
            (PairFact::Unreadable, _) => PairVerdict::NotChecked,
        }
    }
}

/// The per-reading table where a reading may hold no row for a line: `None` when either line has none (nothing has
/// read the lines yet); otherwise [`PairFact::of`].
pub fn pair_fact(first: Option<CodeFact>, second: Option<CodeFact>) -> Option<PairFact> {
    Some(PairFact::of(first?, second?))
}

/// Whether a premise has held: the one part of its state the verdict reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldState {
    /// Never seen whole (`dormant`): law 3, a claim that never held cannot break, needs both lines seen together to
    /// arm it, so one line gone reads as absent.
    Dormant,
    /// Seen whole at some time (`holds`, `broken`, `uncheckable`): it keeps holding on one line.
    HasHeld,
}

/// A pair's verdict from one reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairVerdict {
    /// Both lines are there (`line_gone: None`), or one is and the premise has held (`line_gone`: the gone line's
    /// index in the stored order).
    Holds { line_gone: Option<u8> },
    /// Both lines are gone, or one is and the premise was never seen whole.
    Absent,
    /// A line could not be read: no verdict. An unread line is never clean.
    NotChecked,
}

/// The pair's verdict from the two lines' facts and the held state: [`PairFact::of`], then [`PairFact::verdict`].
pub fn pair_verdict(first: CodeFact, second: CodeFact, held: HeldState) -> PairVerdict {
    PairFact::of(first, second).verdict(held)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use sha2::{Digest, Sha256};

    const OTHER: &str = "github:a/b:x.rs#fn b() {}";

    fn refusal(expression: &str) -> CodeRefusal {
        CodePair::parse(expression).expect_err(expression)
    }

    #[test]
    fn parses_two_lines_of_one_repository() {
        let p = CodePair::parse(
            "github:Acme/Widgets:src/lib.rs#let x = 1;\ngithub:acme/widgets:src/lib.rs#let y = 2;",
        )
        .unwrap();
        assert_eq!(p.repository(), "github:acme/widgets");
        assert_eq!(p.lines()[0].text(), "let x = 1;");
        assert_eq!(
            p.expression(),
            "github:acme/widgets:src/lib.rs#let x = 1;\ngithub:acme/widgets:src/lib.rs#let y = 2;"
        );
    }

    #[test]
    fn stored_form_is_sorted_whatever_the_order() {
        let a = "github:acme/widgets:src/lib.rs#let x = 1;";
        let b = "github:acme/widgets:src/lib.rs#let y = 2;";
        let ab = CodePair::parse(&format!("{a}\n{b}")).unwrap();
        let ba = CodePair::parse(&format!("{b}\n{a}")).unwrap();
        assert_eq!(ba.expression(), ab.expression());
        assert_eq!(ba.expression(), format!("{a}\n{b}"));
        assert!(ba.lines()[0].to_line() < ba.lines()[1].to_line());
        assert_eq!(ba.lines()[0].text(), "let x = 1;");
    }

    #[test]
    fn one_line_is_refused() {
        assert_eq!(CodePair::parse("github:a/b:x.rs#fn a() {}").unwrap_err(), CodeRefusal::NotTwoLines);
    }

    #[test]
    fn three_lines_are_refused() {
        assert_eq!(
            refusal("github:a/b:x.rs#fn a() {}\ngithub:a/b:x.rs#fn b() {}\ngithub:a/b:x.rs#fn c() {}"),
            CodeRefusal::NotTwoLines
        );
    }

    #[test]
    fn two_repositories_are_refused() {
        assert_eq!(
            refusal("github:a/b:x.rs#fn a() {}\ngithub:a/c:x.rs#fn b() {}"),
            CodeRefusal::TwoRepositories
        );
    }

    #[test]
    fn two_separate_premises_are_refused() {
        // The run never exercised this: two unrelated lines from two files of one repository are ONE premise, and
        // the same two lines sent as two `code` premises of one line each are each refused.
        assert!(CodePair::parse("github:a/b:x.rs#fn a() {}\ngithub:a/b:y.rs#fn b() {}").is_ok());
        assert_eq!(CodePair::parse("github:a/b:x.rs#fn a() {}").unwrap_err(), CodeRefusal::NotTwoLines);
        assert_eq!(CodePair::parse("github:a/b:y.rs#fn b() {}").unwrap_err(), CodeRefusal::NotTwoLines);
    }

    #[test]
    fn dotted_repository_name_parses() {
        // Never exercised by the run: a repository named with dots, and a path with dots.
        let p = CodePair::parse("github:acme/widgets.js:src/index.d.ts#export const a = 1;\ngithub:acme/widgets.js:src/index.d.ts#export const b = 2;").unwrap();
        assert_eq!(p.repository(), "github:acme/widgets.js");
        assert_eq!(p.lines()[0].path(), "src/index.d.ts");
    }

    #[test]
    fn gitlab_nested_group_parses() {
        let p = CodePair::parse(
            "gitlab:group/sub/project:cmd/main.go#func main() {\ngitlab:group/sub/project:cmd/main.go#os.Exit(run())",
        )
        .unwrap();
        assert_eq!(p.repository(), "gitlab:group/sub/project");
        assert_eq!(p.lines()[0].repository(), "gitlab:group/sub/project");
        assert_eq!(p.lines()[0].path(), "cmd/main.go");
    }

    #[test]
    fn text_beginning_with_hash() {
        // Review focus 1: the split is on the FIRST `#`, so the text keeps its own `#`.
        let p = CodePair::parse("github:a/b:src/x.rs##[derive(Debug)]\ngithub:a/b:src/x.rs#pub struct X;").unwrap();
        let line = p.lines()[0];
        assert_eq!(line.path(), "src/x.rs");
        assert_eq!(line.text(), "#[derive(Debug)]");
        assert_eq!(line.to_line(), "github:a/b:src/x.rs##[derive(Debug)]");
        assert_eq!(CodePair::parse(&p.expression()).unwrap(), p);
    }

    #[test]
    fn carriage_return_is_multi_line() {
        // Review focus 2: `\r` is not a line separator, and a text holding one is never stored.
        assert_eq!(refusal("github:a/b:x.rs#fn a()\r{}\ngithub:a/b:x.rs#fn b() {}"), CodeRefusal::MultiLine);
        assert_eq!(refusal("github:a/b:x.rs#a\rb\ngithub:a/b:x.rs#c"), CodeRefusal::MultiLine);
        assert_eq!(refusal("github:a/b:x.rs#fn a() {}\rgithub:a/b:x.rs#fn b() {}"), CodeRefusal::MultiLine);
        assert_eq!(refusal("github:a/b:x.rs#fn a() {}\n\rgithub:a/b:x.rs#fn b() {}"), CodeRefusal::MultiLine);
    }

    #[test]
    fn crlf_between_lines_is_a_separator() {
        let lf = CodePair::parse("github:a/b:x.rs#fn a() {}\ngithub:a/b:x.rs#fn b() {}").unwrap();
        for crlf in [
            "github:a/b:x.rs#fn a() {}\r\ngithub:a/b:x.rs#fn b() {}",
            "github:a/b:x.rs#fn a() {}\r\ngithub:a/b:x.rs#fn b() {}\r\n",
        ] {
            let p = CodePair::parse(crlf).unwrap();
            assert_eq!(p.expression(), lf.expression());
            assert!(!p.expression().contains('\r'));
        }
    }

    #[test]
    fn limit_is_2048_bytes_with_multibyte() {
        // Review focus 3. The second line ends in `é` (two bytes), so one more byte in the first line puts the
        // 2048-byte boundary inside that character.
        let first = "github:a/b:x.rs#fn a() {} // ";
        let second = "github:a/b:x.rs#fn b() {} // ";
        let room = MAX_EXPRESSION_BYTES - (first.len() + 1 + second.len());
        let pad = if room % 2 == 1 { "x" } else { "" };
        let tail = "é".repeat(room / 2);
        let at_limit = format!("{first}{pad}\n{second}{tail}");
        assert_eq!(at_limit.len(), MAX_EXPRESSION_BYTES);
        assert!(CodePair::parse(&at_limit).is_ok());

        let over = format!("{first}{pad}y\n{second}{tail}");
        assert_eq!(over.len(), MAX_EXPRESSION_BYTES + 1);
        assert!(!over.is_char_boundary(MAX_EXPRESSION_BYTES), "the boundary must fall inside a character");
        assert_eq!(refusal(&over), CodeRefusal::TooLong);
    }

    #[test]
    fn composed_and_decomposed_are_two_lines() {
        // Review focus 4: the compare does no Unicode normalisation, deliberately.
        let p = CodePair::parse("github:a/b:x.rs#let s = \"caf\u{e9}\";\ngithub:a/b:x.rs#let s = \"cafe\u{301}\";");
        assert!(p.is_ok(), "{p:?}");
        assert!(!contains("caf\u{e9}", "cafe\u{301}"));
        assert!(!contains("cafe\u{301}", "caf\u{e9}"));
    }

    #[test]
    fn no_word_is_refused() {
        assert_eq!(refusal(&format!("github:a/b:x.rs#---\n{OTHER}")), CodeRefusal::NoWord);
        assert_eq!(refusal(&format!("{OTHER}\ngithub:a/b:x.rs#{{}}")), CodeRefusal::NoWord);
    }

    #[test]
    fn bad_paths_are_refused() {
        for path in ["/abs", "a/../b", "a\0b", "", "..", "a/..", "./x.rs", "a/./b.rs", "a//b.rs", "a/b/", " x.rs", "x.rs ", "x.rs\t"] {
            assert_eq!(refusal(&format!("github:a/b:{path}#fn a() {{}}\n{OTHER}")), CodeRefusal::BadPath, "{path:?}");
        }
    }

    #[test]
    fn no_text_is_refused() {
        assert_eq!(refusal(&format!("github:a/b:x.rs\n{OTHER}")), CodeRefusal::NoText);
        assert_eq!(refusal(&format!("github:a/b:x.rs#\n{OTHER}")), CodeRefusal::NoText);
    }

    #[test]
    fn not_a_repository_is_refused() {
        for line in ["x.rs#a", "github:x.rs#a", "svn:a/b:x#a"] {
            assert_eq!(refusal(&format!("{line}\n{OTHER}")), CodeRefusal::NotARepository, "{line:?}");
        }
    }

    #[test]
    fn one_inside_the_other_is_refused() {
        assert_eq!(normalise("foo(a, b)"), normalise("foo( a,b )"));
        assert_eq!(
            refusal("github:a/b:x.rs#foo(a, b)\ngithub:a/b:y.rs#foo( a,b )"),
            CodeRefusal::OneInsideTheOther
        );
        assert_eq!(
            refusal("github:a/b:x.rs#let x = 1;\ngithub:a/b:x.rs#let x = 1; // note"),
            CodeRefusal::OneInsideTheOther
        );
        assert_eq!(
            refusal("github:a/b:x.rs#let x = 1; // note\ngithub:a/b:x.rs#let x = 1;"),
            CodeRefusal::OneInsideTheOther
        );
    }

    /// `contains` is exactly the composition of the two halves, over a spread of inputs.
    #[test]
    fn contains_is_normalise_then_normalised_contains() {
        let hays = [
            "fn f() {\n    call(alpha,\n        beta);\n}",
            "let  x\t=\n 1;",
            "caf\u{e9} = 'a',\n)",
            "call(a,,)",
            "",
            "fn A() {}",
            "fooBAR baz",
            "x = `y`;",
        ];
        let needles = ["call(alpha, beta)", "let x=1;", "caf\u{e9}", "a)", "", " ", "fn a()", "foo", "BAR baz", "x = \"y\";", ",,", "call(a)"];
        for h in hays {
            for n in needles {
                assert_eq!(contains(h, n), normalised_contains(&normalise(h), n), "{h:?} / {n:?}");
            }
        }
    }

    #[test]
    fn compare_matches_the_run() {
        // The compare's five reference examples.
        // Reflowed arguments.
        assert!(contains("fn f() {\n    call(alpha,\n        beta);\n}", "call(alpha, beta)"));
        // Quote style.
        assert!(contains("let s = 'x';", "let s = \"x\";"));
        assert!(contains("let s = `x`;", "let s = 'x';"));
        // A trailing comma, before a closing bracket or at the end of the text.
        assert!(contains("f(a, b,)", "f(a, b)"));
        assert!(contains("let v = [\n  1,\n  2,\n];", "[1, 2]"));
        assert!(contains("{ a: 1 }", "a: 1,"));
        // The word boundary, at both ends and at each end alone.
        assert!(!contains("let max = 10;", "x = 1"));
        assert!(!contains("x = 10", "x = 1"));
        assert!(!contains("max = 1", "x = 1"));
        assert!(!contains("x = 50", "= 5"));
        assert!(!contains("MAX_RETRY_COUNT: u32 = 3", "MAX_RETRY"));
        assert!(!contains("password = \"hunter2\"", "password = \"hun"));
        assert!(contains("let x = 1;", "x = 1"));
        // A later match counts when an earlier one runs on into a word.
        assert!(contains("maxval = 1; val = 1", "val = 1"));
        // Tab against space; and the one space between two words stays.
        assert!(contains("let\tx = 1;", "let x = 1;"));
        assert!(!contains("notready", "not ready"));
        assert!(!contains("not ready", "notready"));
    }

    #[test]
    fn hash_is_of_one_line() {
        let p = CodePair::parse(
            "github:acme/widgets:src/lib.rs#let x = 1;\ngithub:acme/widgets:src/lib.rs#let y = 2;",
        )
        .unwrap();
        let [a, b] = p.lines();
        assert_ne!(a.hash(), b.hash());
        for line in [a, b] {
            assert_eq!(line.hash(), hex::encode(Sha256::digest(line.to_line().as_bytes())));
        }
        assert_eq!(a.hash(), "d6b4c140d38661e9db97f2d436780cc01321cca7885c648d579014f79aeb002d");
        assert_eq!(b.hash(), "2389d31eba2b0c656fa9023460307e66168e91d806eed3b173d2191c3459f0e8");
    }

    /// The adversarial self-test's inputs, each with the answer it must get.
    #[test]
    fn attacks_from_the_self_test() {
        use CodeRefusal::*;
        let a = "github:a/b:x.rs#fn a() {}";
        let b = "github:a/b:x.rs#fn b() {}";
        let refused: &[(&str, CodeRefusal)] = &[
            ("", NotTwoLines),
            ("\n", NotTwoLines),
            ("\n\n", NotTwoLines),
            (&format!("{a}\n{b}\n\n"), NotTwoLines),
            (&format!("{a}\n{a}"), OneInsideTheOther),
            (&format!("github:a/b:x.rs#\t\n{b}"), NoWord),
            (&format!("github:a/b:x.rs#_\n{b}"), NoWord),
            (&format!("github:a/b:x.rs#\u{200b}\n{b}"), NoWord),
            (&format!("github:a/b:x.rs#\u{301}\n{b}"), NoWord),
            (&format!("github:a/b:x.rs##\n{b}"), NoWord),
            ("#\n#", NoText),
            (&format!("gitlab:group:x.rs#fn a\n{b}"), NotARepository),
            (&format!("https://github.com/a/b:x.rs#fn a\n{b}"), NotARepository),
            (&format!("git@github.com:a/b:x.rs#fn a\n{b}"), NotARepository),
            (&format!("github:a/b?x:x.rs#fn a\n{b}"), NotARepository),
            (&format!("github:a/b.git:x.rs#fn a\n{b}"), NotARepository),
            (&format!("github:/a/b:x.rs#fn a\n{b}"), NotARepository),
            (&format!("local:a/b:x.rs#fn a\n{b}"), NotARepository),
            (&format!("\u{feff}github:a/b:x.rs#fn a\n{b}"), NotARepository),
            (&format!("github:a/b:x.rs#fn a()\n{b}\r"), MultiLine),
            ("github:a/b:x.rs#fn a()\ngithub:a/b:y.rs#fn a()", OneInsideTheOther),
            ("github:a/b:x.rs#fn a()\0\ngithub:a/b:/y.rs#fn b()", BadPath),
        ];
        for (expression, refusal) in refused {
            assert_eq!(CodePair::parse(expression).map(|p| p.expression()), Err(*refusal), "{expression:?}");
        }

        let stored: &[(&str, &str)] = &[
            (&format!("{a}\n{b}\n"), "github:a/b:x.rs#fn a() {}\ngithub:a/b:x.rs#fn b() {}"),
            ("GITHUB:ACME/WIDGETS:x.rs#fn A\ngithub:acme/widgets/:x.rs#fn a", "github:acme/widgets:x.rs#fn A\ngithub:acme/widgets:x.rs#fn a"),
            (" github:a/b :x.rs#fn a\ngithub:a/b:x.rs#fn b", "github:a/b:x.rs#fn a\ngithub:a/b:x.rs#fn b"),
            ("github:a/b:src/C#/x.cs#using A;\ngithub:a/b:x.rs#fn b", "github:a/b:src/C#/x.cs#using A;\ngithub:a/b:x.rs#fn b"),
            ("github:a/b:src/a:b.rs#a: u32 = 1\ngithub:a/b:x.rs#fn b", "github:a/b:src/a:b.rs#a: u32 = 1\ngithub:a/b:x.rs#fn b"),
            ("github:a/b:a..b/x.rs#fn a\ngithub:a/b:x.rs#fn b", "github:a/b:a..b/x.rs#fn a\ngithub:a/b:x.rs#fn b"),
            ("github:a/b:x.rs#  fn a  \ngithub:a/b:x.rs#\u{663}", "github:a/b:x.rs#  fn a  \ngithub:a/b:x.rs#\u{663}"),
            // A NUL in a text parses (only a path refuses one); the route's control-character gate
            // refuses every premise expression holding one before anything is stored.
            ("github:a/b:x.rs#fn a()\0\ngithub:a/b:x.rs#fn b()", "github:a/b:x.rs#fn a()\0\ngithub:a/b:x.rs#fn b()"),
        ];
        for (expression, form) in stored {
            assert_eq!(CodePair::parse(expression).map(|p| p.expression()).as_deref(), Ok(*form), "{expression:?}");
        }
        // The `#` split is a decision: a path holding `#` is cut at the first one, so what follows is text.
        assert_eq!(CodePair::parse("github:a/b:src/C#/x.cs#using A;\ngithub:a/b:x.rs#fn b").unwrap().lines()[0].path(), "src/C");
        // M2: a path that parses but no listing can hold is refused, whichever line carries it.
        assert_eq!(CodePair::parse("github:a/b:./x.rs#fn a\ngithub:a/b:y.rs#fn b"), Err(BadPath));
        let at_2047 = format!("{a} {}\n{b}", "x".repeat(MAX_EXPRESSION_BYTES - 1 - a.len() - 2 - b.len()));
        assert_eq!(at_2047.len(), MAX_EXPRESSION_BYTES - 1);
        assert!(CodePair::parse(&at_2047).is_ok());
        assert_eq!(CodePair::parse(&format!("{at_2047}xy")).unwrap_err(), TooLong);

        // The compare.
        assert!(!contains("abc", ""));
        assert!(!contains("", ""));
        assert!(!contains("f(a,)", ","));
        assert!(!contains("fn a", "fn\u{200b}a"));
        assert!(contains("a\u{1c}b", "a b"));
        assert!(contains("let\u{a0}x = 1;", "let x = 1;"));
        assert!(contains("let x = 1;\r\nlet y = 2;\r\n", "let y = 2;"));
        assert!(!contains("aaa", "aa"));
        assert!(contains("a aa", "aa"));
        assert!(!contains("\u{e9}\u{e9}", "\u{e9}"));
        assert!(contains("it's", "it`s"));
        assert!(contains("f(a, ,)", "f(a)"));
        assert!(contains("a,\n", "a"));
        assert!(contains("foo (a)", "foo(a)"));
        assert!(!contains("fn A()", "fn a()"));
        assert!(contains("x\n\n\t  =\n1", "x = 1"));
        // A whole file of near misses: every candidate runs on into a word, and the scan stays linear.
        let file = "ax = 1".repeat(350_000);
        assert!(!contains(&file, "x = 1"));
    }

    // ---- property tests -----------------------------------------------------

    /// Text drawn mostly from the characters the compare treats specially.
    fn text() -> impl Strategy<Value = String> {
        prop_oneof![
            "[ \t\n\r\u{a0}\u{1c},'`\"(){}\\[\\];=a-c_0-9\u{e9}\u{301}]{0,40}",
            any::<String>(),
        ]
    }

    /// One line that parses on its own, from two repositories and three spellings of one of them.
    fn good_line() -> impl Strategy<Value = String> {
        (
            prop::sample::select(vec!["github:acme/widgets", "GitHub:Acme/Widgets/", "github:acme/gadgets", "gitlab:group/sub/project"]),
            "[a-z]{1,6}(/[a-z]{1,6}){0,2}\\.rs",
            "[ ,'`\"(){};=a-c_0-9]{0,12}[a-c0-9][ ,'`\"(){};=a-c_0-9#:]{0,12}",
        )
            .prop_map(|(repository, path, text)| format!("{repository}:{path}#{text}"))
    }

    /// Any line: one that parses, or one of the shapes each refusal is for.
    fn any_line() -> impl Strategy<Value = String> {
        prop_oneof![
            4 => good_line(),
            1 => "[a-z:/#. ()\\-]{0,24}",
            1 => "github:acme/widgets:x\\.rs#?",
            1 => "(svn|github|gitlab):[a-z]{1,4}(:x\\.rs)?#fn a",
            1 => "github:acme/widgets:(/[a-z]{0,3}|[a-z]{1,2}/\\.\\./[a-z]{1,2}|)#fn a",
            1 => "github:acme/widgets:x\\.rs#[ {}();=-]{1,6}",
        ]
    }

    proptest! {
        #[test]
        fn normalise_is_idempotent(t in text()) {
            let once = normalise(&t);
            prop_assert_eq!(normalise(&once), once);
        }

        #[test]
        fn a_match_survives_more_text_after_it(before in text(), l in text(), after in text(), tail in text()) {
            // The line is written into the text, so the premise holds often enough to test the property.
            let t = format!("{before}{l}{after}");
            if contains(&t, &l) {
                let longer = format!("{t}\n{tail}");
                prop_assert!(contains(&longer, &l));
            }
        }

        #[test]
        fn the_order_of_the_two_lines_does_not_matter(a in good_line(), b in good_line()) {
            let ab = CodePair::parse(&format!("{a}\n{b}")).map(|p| p.expression());
            let ba = CodePair::parse(&format!("{b}\n{a}")).map(|p| p.expression());
            prop_assert_eq!(ab, ba);
        }

        #[test]
        fn a_refused_line_decides_whatever_the_order(a in any_line(), b in any_line()) {
            // When both lines are refused for different reasons, the first line's refusal is the message
            // (the stated order); otherwise the order of the two lines changes nothing.
            let (ra, rb) = (parse_line(&a).err(), parse_line(&b).err());
            let ab = CodePair::parse(&format!("{a}\n{b}")).map(|p| p.expression());
            let ba = CodePair::parse(&format!("{b}\n{a}")).map(|p| p.expression());
            match (ra, rb) {
                (Some(x), Some(y)) if x != y && !a.is_empty() && !b.is_empty() => {
                    prop_assert_eq!(ab, Err(x));
                    prop_assert_eq!(ba, Err(y));
                }
                _ => prop_assert_eq!(ab, ba),
            }
        }

        #[test]
        fn crlf_between_lines_equals_lf(a in any_line(), b in any_line()) {
            let lf = CodePair::parse(&format!("{a}\n{b}")).map(|p| p.expression());
            let crlf = CodePair::parse(&format!("{a}\r\n{b}")).map(|p| p.expression());
            prop_assert_eq!(lf, crlf);
        }

        #[test]
        fn the_stored_form_parses_to_itself(a in good_line(), b in good_line()) {
            if let Ok(p) = CodePair::parse(&format!("{a}\n{b}")) {
                let again = CodePair::parse(&p.expression()).unwrap();
                prop_assert_eq!(again.expression(), p.expression());
                prop_assert_eq!(again, p);
            }
        }
    }
}
