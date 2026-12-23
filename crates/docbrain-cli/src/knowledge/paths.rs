// SPDX-License-Identifier: MIT
//! The repository a command runs in, and its path arguments: relative to the current directory as git takes
//! them, an absolute path accepted inside the work tree, every one turned into the root-relative form the crate's
//! paths have (`SEMANTICS.md` §Paths and globs).

use std::path::{Component, Path, PathBuf};
use std::process::Command;

use docbrain_knowledge::git::{GitError, GitRepo};

/// The repository found from the current directory.
pub(crate) struct Session {
    pub repo: GitRepo,
    /// The work tree's top, as git resolves it; `None` in a bare repository.
    pub top: Option<PathBuf>,
    /// The current directory relative to the top, with a trailing `/` (`""` at the top), as `git rev-parse
    /// --show-prefix` prints it.
    pub prefix: String,
    /// A shallow clone: history past its boundary is not here.
    pub shallow: bool,
}

/// Why a path argument names nothing in the repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PathRefusal {
    Outside,
    UnderGit,
}

impl PathRefusal {
    /// The one line that says so, naming the argument as typed.
    pub(crate) fn line(self, arg: &str) -> String {
        match self {
            PathRefusal::Outside => format!("{arg} is outside the repository"),
            PathRefusal::UnderGit => format!("{arg} is inside .git, which holds no files of the repository"),
        }
    }
}

/// The first line of `text`, trimmed; git's `fatal: ` dropped.
fn one_line(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("git failed");
    line.strip_prefix("fatal: ").unwrap_or(line).to_owned()
}

/// `text` on one line: its non-empty lines, trimmed, joined by `; `.
pub(super) fn flat(text: &str) -> String {
    text.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("; ")
}

/// `git rev-parse <args>` in `cwd`, as the user's own git would run it there; stdout, or the one-line error.
pub(super) fn rev_parse(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .current_dir(cwd)
        .env("LC_ALL", "C")
        .arg("rev-parse")
        .args(args)
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !out.status.success() {
        return Err(one_line(&String::from_utf8_lossy(&out.stderr)));
    }
    String::from_utf8(out.stdout).map_err(|_| "the repository's path is not UTF-8".to_owned())
}

impl Session {
    /// The repository at or above `cwd`; the error is the one line the command prints before it exits 3.
    pub(crate) fn open(cwd: &Path) -> Result<Session, String> {
        let repo = GitRepo::discover(cwd).map_err(|e| match e {
            GitError::NotARepo => "not a git repository: run this inside one".to_owned(),
            other => one_line(&other.to_string()),
        })?;
        let flags = rev_parse(cwd, &["--is-bare-repository", "--is-shallow-repository"])?;
        let mut flags = flags.lines().map(|l| l == "true");
        let (bare, shallow) = (flags.next().unwrap_or(false), flags.next().unwrap_or(false));
        if bare {
            return Ok(Session { repo, top: None, prefix: String::new(), shallow });
        }
        let out = rev_parse(cwd, &["--show-toplevel", "--show-prefix"])?;
        let mut lines = out.lines();
        let top = lines.next().filter(|t| !t.is_empty()).ok_or_else(|| "git printed no work tree".to_owned())?;
        let prefix = lines.next().unwrap_or_default().to_owned();
        Ok(Session { repo, top: Some(PathBuf::from(top)), prefix, shallow })
    }

    /// `arg` as a path from the work tree's top: `""` is the top itself.
    pub(crate) fn to_root(&self, arg: &str) -> Result<String, PathRefusal> {
        if !Path::new(arg).is_absolute() {
            return normalise(&format!("{}{arg}", self.prefix));
        }
        let top = self.top.as_deref().ok_or(PathRefusal::Outside)?;
        let spelled = lexical(Path::new(arg));
        if let Ok(rest) = spelled.strip_prefix(top) {
            return from_components(rest);
        }
        // The path may reach the work tree through a symlink (a temporary directory often does): resolve the
        // deepest part of it that exists, keep the rest as typed.
        let (mut base, mut tail) = (spelled.as_path(), Vec::new());
        loop {
            if let Ok(real) = std::fs::canonicalize(base) {
                let full = tail.iter().rev().fold(real, |p, s| p.join(s));
                return full.strip_prefix(top).map_err(|_| PathRefusal::Outside).and_then(from_components);
            }
            match (base.file_name(), base.parent()) {
                (Some(name), Some(parent)) => {
                    tail.push(name);
                    base = parent;
                }
                _ => return Err(PathRefusal::Outside),
            }
        }
    }
}

/// What git says, under `LC_ALL=C` and with `fatal: ` dropped, when a directory holds no work tree: outside every
/// repository ("(or any of the parent directories)", or "(or any parent up to mount point …)"), and inside `.git` or a
/// bare repository. Never git's "not a git repository: <where>" for a `.git` file or `GIT_DIR` that leads nowhere:
/// that is git failing in a checkout (#1107 recheck M1).
const NO_WORK_TREE: [&str; 2] = ["not a git repository (or any", "this operation must be run in a work tree"];

/// The work tree the absolute path `path` is in, as git spells its top: git asked in the deepest directory on the
/// path that is there, after a link that is the path itself is followed (E1). `Ok(None)` outside a work tree, inside
/// `.git` or in a bare repository. `Err` with one line when git could not run, or failed in any other way (a checkout
/// it refuses as another user's, #1107): that is never taken for "no repository".
pub(super) fn tree_of(path: &Path) -> Result<Option<PathBuf>, String> {
    let spelled = lexical(path);
    let Some(real) = real_of(&leads_to(&spelled).unwrap_or(spelled)) else { return Ok(None) };
    let Some(dir) = real.ancestors().find(|at| at.is_dir()) else { return Ok(None) };
    match rev_parse(dir, &["--show-toplevel"]) {
        Ok(top) => Ok(top.lines().next().filter(|t| !t.is_empty()).map(PathBuf::from)),
        Err(line) if NO_WORK_TREE.iter().any(|said| line.starts_with(said)) => Ok(None),
        Err(line) => Err(line),
    }
}

/// Whether the checkout at `top` has a remote, whatever its name or host; `Err` with one line when git could not run
/// or failed.
pub(super) fn has_remote(top: &Path) -> Result<bool, String> {
    let out = Command::new("git")
        .current_dir(top)
        .env("LC_ALL", "C")
        .arg("remote")
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !out.status.success() {
        return Err(one_line(&String::from_utf8_lossy(&out.stderr)));
    }
    Ok(out.stdout.iter().any(|b| !b.is_ascii_whitespace()))
}

/// The absolute path `path` as a path from the work tree's top `top`, spelled as git spells it: `""` is the top
/// itself. The edit hook places a file by this rule (#522 T9 (3)): a link below the top is kept as typed (L3), and
/// the hook sends where it leads beside it (`leads_within`). `Session::to_root` resolves such a link instead; making
/// the two one rule is a later change.
pub(super) fn from_top(top: &Path, path: &Path) -> Result<String, PathRefusal> {
    let spelled = lexical(path);
    if let Ok(rest) = spelled.strip_prefix(top) {
        return from_components(rest);
    }
    // The top spelled another way, through a link above it (a temporary directory often is): the shallowest
    // directory on the path that is the top, and the rest as typed, as the top spelled as git spells it gives. A
    // link below the top is not followed then either (L3).
    let at_top = spelled.ancestors().filter(|at| std::fs::canonicalize(at).is_ok_and(|real| real == top)).last();
    if let Some(rest) = at_top.and_then(|at| spelled.strip_prefix(at).ok()) {
        return from_components(rest);
    }
    // The path may reach the work tree through a link elsewhere (a link in another tree into this one): resolve
    // the deepest part of it that exists, keep the rest as typed. A link that is the path itself is followed first,
    // also to a name not there yet, which a write through it makes (E1).
    let full = real_of(&leads_to(&spelled).unwrap_or(spelled)).ok_or(PathRefusal::Outside)?;
    full.strip_prefix(top).map_err(|_| PathRefusal::Outside).and_then(from_components)
}

/// The real location of `path`, an absolute path: the deepest part of it that is there, resolved by the system, and
/// the rest as typed. `None` when no part of it is there.
fn real_of(path: &Path) -> Option<PathBuf> {
    let (mut base, mut tail) = (path, Vec::new());
    loop {
        if let Ok(real) = std::fs::canonicalize(base) {
            return Some(tail.iter().rev().fold(real, |p, s| p.join(s)));
        }
        tail.push(base.file_name()?);
        base = base.parent()?;
    }
}

/// Where `placed`, a path from the work tree's top `top`, leads when a link stands on it below the top (E3,
/// R522-67): each link on the way resolved, the last component's chain included, also to a name not there yet,
/// which a write through it makes. `None` when no name on the way is a link: each is looked at once, without
/// following it, up to the first link or the first name not there. `None` too when it leads outside the tree, into
/// `.git`, to the top itself, or back to `placed`.
pub(super) fn leads_within(top: &Path, placed: &str) -> Option<String> {
    let placed = normalise(placed).ok()?;
    // The system resolves the case of a name on a volume that ignores case, so a path is a link only when one of
    // its names is: a resolved path that differs from the typed one says nothing.
    let mut at = top.to_owned();
    for name in placed.split('/').filter(|name| !name.is_empty()) {
        at.push(name);
        match std::fs::symlink_metadata(&at) {
            Ok(meta) if meta.is_symlink() => return resolved_within(top, &placed),
            Ok(_) => {}
            Err(_) => return None,
        }
    }
    None
}

/// Where `placed`, a path from `top` with a link on it, leads in that tree; see `leads_within`.
fn resolved_within(top: &Path, placed: &str) -> Option<String> {
    let spelled = top.join(placed);
    let full = real_of(&leads_to(&spelled).unwrap_or(spelled))?;
    let name = from_components(full.strip_prefix(std::fs::canonicalize(top).ok()?).ok()?).ok()?;
    (!name.is_empty() && name != placed).then_some(name)
}

/// The most links followed from a path's last component: Linux's bound on a chain of links (macOS's is 32).
const LINK_HOPS: usize = 40;

/// Where `path` leads when its last component is a link: that link, and each link it leads to, followed to the first
/// name that is no link, which may not be there; each target is taken from the directory of the link that names it,
/// as the system takes it. `None` when the last component is no link, or the chain is longer than `LINK_HOPS` or
/// cannot be read.
pub(super) fn leads_to(path: &Path) -> Option<PathBuf> {
    let mut at = path.to_owned();
    for hop in 0..=LINK_HOPS {
        if !std::fs::symlink_metadata(&at).is_ok_and(|m| m.is_symlink()) {
            return (hop > 0).then_some(at);
        }
        let target = std::fs::read_link(&at).ok()?;
        at = at.parent().unwrap_or(Path::new("/")).join(target);
    }
    None
}

/// An absolute path with `.` and `..` resolved as text, as git resolves a pathspec.
fn lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

fn from_components(rest: &Path) -> Result<String, PathRefusal> {
    let parts: Option<Vec<&str>> = rest.components().map(|c| c.as_os_str().to_str()).collect();
    normalise(&parts.ok_or(PathRefusal::Outside)?.join("/"))
}

/// A path relative to the top, its `.` and empty segments dropped and each `..` taken back; one that climbs above
/// the top is outside, one with a `.git` segment is refused.
fn normalise(rel: &str) -> Result<String, PathRefusal> {
    let mut out: Vec<&str> = Vec::new();
    for seg in rel.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                out.pop().ok_or(PathRefusal::Outside)?;
            }
            s => out.push(s),
        }
    }
    if out.iter().any(|s| s.eq_ignore_ascii_case(".git")) {
        return Err(PathRefusal::UnderGit);
    }
    Ok(out.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::knowledge::testrepo::Repo;

    fn session(r: &Repo, sub: &str) -> Session {
        let cwd = r.dir().join(sub);
        std::fs::create_dir_all(&cwd).unwrap();
        Session::open(&cwd).unwrap()
    }

    #[test]
    fn flat_joins_the_lines_of_a_message() {
        assert_eq!(flat("fatal: a\n\n  b \r\n"), "fatal: a; b");
        assert_eq!(flat("one"), "one");
        assert_eq!(flat(""), "");
    }

    #[test]
    fn relative_to_cwd() {
        let r = Repo::new();
        assert_eq!(session(&r, "charts").to_root("api/values.yaml"), Ok("charts/api/values.yaml".to_owned()));
        assert_eq!(session(&r, "").to_root("charts/api/values.yaml"), Ok("charts/api/values.yaml".to_owned()));
        assert_eq!(session(&r, "charts/api").prefix, "charts/api/");
    }

    #[test]
    fn dot_segments() {
        let r = Repo::new();
        let s = session(&r, "charts/api");
        assert_eq!(s.to_root("./values.yaml"), Ok("charts/api/values.yaml".to_owned()));
        assert_eq!(s.to_root("../web/./x//y.yaml"), Ok("charts/web/x/y.yaml".to_owned()));
        assert_eq!(s.to_root("../../services/"), Ok("services".to_owned()));
        assert_eq!(s.to_root("../.."), Ok(String::new()));
        assert_eq!(s.to_root("."), Ok("charts/api".to_owned()));
    }

    #[test]
    fn absolute_inside() {
        let r = Repo::new();
        let s = session(&r, "charts");
        // The temporary directory may sit behind a symlink (macOS's /var); git reports the resolved top.
        let spelled = r.dir().join("services/billing/retry.rs");
        assert_eq!(s.to_root(spelled.to_str().unwrap()), Ok("services/billing/retry.rs".to_owned()));
        let resolved = std::fs::canonicalize(r.dir()).unwrap().join("charts/api");
        assert_eq!(s.to_root(resolved.to_str().unwrap()), Ok("charts/api".to_owned()));
        assert_eq!(s.to_root(std::fs::canonicalize(r.dir()).unwrap().to_str().unwrap()), Ok(String::new()));
    }

    /// The edit hook's placing (#522 T9 (3)): however the top is spelled, a link below it is kept as typed (L3): a
    /// link to a folder of the tree, and one to a folder outside it, as the top spelled as git spells it gives.
    #[test]
    fn from_top_keeps_a_link_below_the_top_as_typed_however_the_top_is_spelled() {
        let r = Repo::new();
        let git_top = session(&r, "").top.unwrap();
        let top = std::fs::canonicalize(r.dir()).unwrap();
        std::fs::create_dir_all(top.join("sub")).unwrap();
        std::os::unix::fs::symlink("sub", top.join("alias")).unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), top.join("out")).unwrap();
        let links = tempfile::tempdir().unwrap();
        let via = links.path().join("top");
        std::os::unix::fs::symlink(&top, &via).unwrap();
        let placed = |p: &Path| from_top(&git_top, p);
        for t in [&top, &via] {
            for (typed, want) in [("alias/x", "alias/x"), ("out/x", "out/x"), ("sub/x", "sub/x"), ("", "")] {
                assert_eq!(placed(&t.join(typed)), Ok(want.to_owned()), "{}", t.join(typed).display());
            }
            assert_eq!(placed(&t.join(".git/x")), Err(PathRefusal::UnderGit), "{}", t.display());
        }
        // A link in another directory into the tree is followed: the path is the tree's.
        std::os::unix::fs::symlink(top.join("sub"), links.path().join("into")).unwrap();
        assert_eq!(placed(&links.path().join("into/x")), Ok("sub/x".to_owned()));
        assert_eq!(placed(&links.path().join("x")), Err(PathRefusal::Outside));
    }

    /// A link elsewhere that is the path itself is placed where it leads (E1): to a file of the tree, and to a name not
    /// there yet, which a write through it makes, also through a chain of links and into a directory not made yet.
    /// A link spelled under the top stays as typed; one that leads outside, or to itself, is outside.
    #[test]
    fn from_top_places_a_link_that_is_the_path_where_it_leads() {
        let r = Repo::new();
        let git_top = session(&r, "").top.unwrap();
        let top = std::fs::canonicalize(r.dir()).unwrap();
        std::fs::create_dir_all(top.join("sub")).unwrap();
        std::fs::write(top.join("sub/x"), "x").unwrap();
        let links = tempfile::tempdir().unwrap();
        let link = |name: &str, to: &Path| std::os::unix::fs::symlink(to, links.path().join(name)).unwrap();
        link("file", &top.join("sub/x"));
        link("new", &top.join("sub/new"));
        link("chain", &links.path().join("new"));
        link("deep", &top.join("sub/not-made/n"));
        link("out", &links.path().join("nowhere"));
        link("loop", &links.path().join("loop"));
        std::os::unix::fs::symlink("sub/new", top.join("dangling")).unwrap();
        let placed = |p: &Path| from_top(&git_top, p);
        for (name, want) in [("file", "sub/x"), ("new", "sub/new"), ("chain", "sub/new"), ("deep", "sub/not-made/n")] {
            assert_eq!(placed(&links.path().join(name)), Ok(want.to_owned()), "{name}");
        }
        for name in ["out", "loop"] {
            assert_eq!(placed(&links.path().join(name)), Err(PathRefusal::Outside), "{name}");
        }
        assert_eq!(placed(&top.join("dangling")), Ok("dangling".to_owned()));
        assert_eq!(leads_to(&links.path().join("chain")), Some(top.join("sub/new")));
        assert_eq!(leads_to(&top.join("sub/x")), None, "no link");
        assert_eq!(leads_to(&links.path().join("loop")), None, "a link that leads to itself");
    }

    /// A path with a link on it below the top also leads somewhere in the tree (E3, R522-67): a link to a file, a link
    /// to a directory on the way, a chain, and a dangling link, to the name a write through it makes. Nothing for a
    /// path with no link on it (also spelled in another case, which the system may resolve to the case on disk), nor
    /// for a link that leads outside the tree, into `.git`, to the top itself, to itself, or through a directory link
    /// that dangles.
    #[test]
    fn a_link_within_the_tree_also_leads_where_it_leads() {
        let r = Repo::new();
        let top = std::fs::canonicalize(r.dir()).unwrap();
        let link = |to: &str, at: &str| std::os::unix::fs::symlink(to, top.join(at)).unwrap();
        for f in ["AGENTS.md", "sub/x", "Docs/CLAUDE.md", "c.md"] {
            std::fs::create_dir_all(top.join(f).parent().unwrap()).unwrap();
            std::fs::write(top.join(f), "x").unwrap();
        }
        link("AGENTS.md", "CLAUDE.md");
        link("sub", "alias");
        link("b.md", "a.md");
        link("c.md", "b.md");
        link("NOTYET.md", "NEW.md");
        link("../sub/x", "Docs/up");
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), top.join("out")).unwrap();
        link(".git/HEAD", "head");
        link(".", "self");
        link("loop", "loop");
        link("nowhere", "dangling-dir");
        let leads = |placed: &str| leads_within(&top, placed);
        for (placed, want) in [
            ("CLAUDE.md", "AGENTS.md"),
            ("alias/x", "sub/x"),
            ("alias/new/deep.md", "sub/new/deep.md"),
            ("a.md", "c.md"),
            ("NEW.md", "NOTYET.md"),
            ("Docs/up", "sub/x"),
            ("self/c.md", "c.md"),
        ] {
            assert_eq!(leads(placed), Some(want.to_owned()), "{placed}");
        }
        for placed in ["AGENTS.md", "sub/x", "c.md", "new/dir/n.md", "", "out/x", "head", "self", "loop", "dangling-dir/x"] {
            assert_eq!(leads(placed), None, "{placed}");
        }
        // Spelled in another case: on a file system that ignores case it is the same file, and still no link.
        if top.join("docs/claude.md").exists() {
            assert_eq!(leads("docs/claude.md"), None, "a case-insensitive file system");
        }
        // The top as git spells it may sit behind a link (macOS's /var): the same names.
        let via = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(&top, via.path().join("top")).unwrap();
        assert_eq!(leads_within(&via.path().join("top"), "CLAUDE.md"), Some("AGENTS.md".to_owned()));
    }

    /// `tree_of` (#1107): the top for a file in the work tree, also one not made yet in a directory not made yet;
    /// `Ok(None)` outside every repository and inside `.git`. A git failure is the other branch, pinned by
    /// `tests/knowledge_hook.rs` `git_failed`, which sets git's environment for the hook's process alone.
    #[test]
    fn tree_of_tells_no_work_tree_from_a_tree() {
        let r = Repo::new();
        let git_top = session(&r, "").top.unwrap();
        let top = std::fs::canonicalize(r.dir()).unwrap();
        assert_eq!(tree_of(&top.join("a/b/new.md")), Ok(Some(git_top.clone())));
        assert_eq!(tree_of(&r.dir().join("x")), Ok(Some(git_top)));
        assert_eq!(tree_of(&top.join(".git/config")), Ok(None), "inside .git");
        assert_eq!(tree_of(&top.join(".git/objects/new")), Ok(None), "deeper inside .git");
        let outside = tempfile::tempdir().unwrap();
        assert_eq!(tree_of(&outside.path().join("a.txt")), Ok(None), "outside every repository");
        // A `.git` file whose git directory is gone (a linked worktree or a submodule copied without it): git says
        // "not a git repository: <where>" (from 2.56 "gitfile does not point to a valid repository: <where>"), which is
        // git failing, never "no work tree" (#1107 recheck M1).
        let broken = tempfile::tempdir().unwrap();
        std::fs::write(broken.path().join(".git"), format!("gitdir: {}\n", broken.path().join("gone").display())).unwrap();
        std::fs::write(broken.path().join("a.txt"), "a\n").unwrap();
        let failed = tree_of(&broken.path().join("a.txt"));
        assert!(matches!(&failed, Err(line) if line.contains(" repository: ")), "{failed:?}");
    }

    /// `has_remote` (#1107): any remote counts, whatever its name or host.
    #[test]
    fn has_remote_sees_any_remote() {
        let r = Repo::new();
        assert_eq!(has_remote(r.dir()), Ok(false));
        r.git(&["remote", "add", "mirror", "git@git.example.internal:team/app.git"]);
        assert_eq!(has_remote(r.dir()), Ok(true));
    }

    #[test]
    fn absolute_outside_is_outside() {
        let r = Repo::new();
        let s = session(&r, "");
        let other = tempfile::tempdir().unwrap();
        assert_eq!(s.to_root(other.path().join("a.yaml").to_str().unwrap()), Err(PathRefusal::Outside));
        assert_eq!(s.to_root("/"), Err(PathRefusal::Outside));
        // A sibling whose name starts with the work tree's is not inside it.
        let sibling = format!("{}-other/a.yaml", std::fs::canonicalize(r.dir()).unwrap().display());
        assert_eq!(s.to_root(&sibling), Err(PathRefusal::Outside));
    }

    #[test]
    fn dotdot_escaping_is_outside() {
        let r = Repo::new();
        assert_eq!(session(&r, "charts").to_root("../../a.yaml"), Err(PathRefusal::Outside));
        assert_eq!(session(&r, "").to_root(".."), Err(PathRefusal::Outside));
        assert_eq!(session(&r, "a/b").to_root("../../../a/b/c"), Err(PathRefusal::Outside));
    }

    #[test]
    fn under_dot_git_is_refused() {
        let r = Repo::new();
        let s = session(&r, "charts");
        assert_eq!(session(&r, "").to_root(".git/config"), Err(PathRefusal::UnderGit));
        assert_eq!(s.to_root("../.git"), Err(PathRefusal::UnderGit));
        assert_eq!(s.to_root("sub/.GIT/hooks/pre-commit"), Err(PathRefusal::UnderGit));
        assert_eq!(s.to_root(r.dir().join(".git/HEAD").to_str().unwrap()), Err(PathRefusal::UnderGit));
        assert_eq!(s.to_root(".gitignore"), Ok("charts/.gitignore".to_owned()));
    }
}
