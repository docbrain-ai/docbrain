// SPDX-License-Identifier: MIT
//! The copy's manifest and what the sync job reports of a branch (#522 design T12, T13; R3, R5, R10, N13, N14; decision
//! 164). Each test builds a repository with the git CLI and checks the report against the bytes it committed itself:
//! the oracle is the test's own literal, never a read through the code under test.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use docbrain_knowledge::bounds::RECORDS_PER_PASS;
use docbrain_knowledge::folder::{scope_of, status};
use docbrain_knowledge::git::GitRepo;
use docbrain_knowledge::sync::{
    BranchReport, MANIFEST_PATH, Manifest, ManifestRecord, RECORDS_PATH, RecordHash, ReportError, Version, Watermark,
    mint_write_id, read_branch, read_branch_bounded,
};
use docbrain_knowledge::{MemTree, Oid};
use sha2::{Digest, Sha256};

const ID_A: &str = "k3v9q2x7m1ab";
const ID_B: &str = "m4n5p6q7r8st";

/// git in `dir` on 2026-01-`day` (author and committer date), apart from the machine's own git settings.
fn command(dir: &Path, day: u32, args: &[&str]) -> Command {
    let date = format!("2026-01-{day:02}T12:00:00Z");
    let mut c = Command::new("git");
    c.current_dir(dir).args(args).env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1");
    for (k, v) in [("GIT_AUTHOR_NAME", "t"), ("GIT_AUTHOR_EMAIL", "t@example.invalid"), ("GIT_COMMITTER_NAME", "t"), ("GIT_COMMITTER_EMAIL", "t@example.invalid")] {
        c.env(k, v);
    }
    c.env("GIT_AUTHOR_DATE", &date).env("GIT_COMMITTER_DATE", &date);
    c
}

/// Runs git; panics on failure; stdout.
fn git_at(dir: &Path, day: u32, args: &[&str]) -> String {
    let out = command(dir, day, args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

fn sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// A record file's text, as `record` writes one.
fn record(id: &str, title: &str, body: &str) -> String {
    format!("---\nknowledge: 1\nid: '{id}'\nkind: 'decision'\ntitle: '{title}'\n---\n{body}\n")
}

/// The manifest's identity file of version `n`, as the job writes one: row `n`, write id `n` in hex.
fn manifest(n: u32) -> String {
    format!(
        "{{\n  \"knowledge_sync\": 1,\n  \"watermark\": {{\n    \"row\": {n},\n    \"chain\": \"{}\"\n  }},\n  \"write_id\": \"{n:032x}\"\n}}\n",
        "c".repeat(64)
    )
}

/// The manifest of write `n`, whose identity file is `manifest(n)`, with `records`.
fn write(n: u32, records: Vec<ManifestRecord>) -> Manifest {
    Manifest { knowledge_sync: 1, watermark: Watermark { row: i64::from(n), chain: "c".repeat(64) }, write_id: format!("{n:032x}"), records }
}

/// What a report says of version `n`.
fn read(n: u32) -> Version {
    Version::Read { watermark: Watermark { row: i64::from(n), chain: "c".repeat(64) }, write_id: format!("{n:032x}") }
}

fn hashes(r: &BranchReport) -> Vec<(String, String)> {
    r.records.iter().map(|h| (h.id.clone(), h.sha256.clone())).collect()
}

struct Repo {
    dir: tempfile::TempDir,
}

impl Repo {
    fn new() -> Repo {
        let dir = tempfile::tempdir().unwrap();
        git_at(dir.path(), 1, &["init", "-q", "-b", "main"]);
        Repo { dir }
    }
    fn path(&self) -> &Path {
        self.dir.path()
    }
    fn git(&self, day: u32, args: &[&str]) -> String {
        git_at(self.path(), day, args)
    }
    fn write(&self, rel: &str, bytes: &[u8]) {
        let p = self.path().join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    }
    fn commit(&self, day: u32, msg: &str) {
        self.git(day, &["add", "-A"]);
        self.git(day, &["commit", "-q", "--allow-empty", "-m", msg]);
    }
    fn head(&self) -> Oid {
        Oid::from_hex(self.git(1, &["rev-parse", "HEAD"]).trim()).unwrap()
    }
    fn report(&self) -> BranchReport {
        read_branch(&GitRepo::discover(self.path()).unwrap(), &self.head()).unwrap()
    }
    /// Writes both of the manifest's files, as one write of the job does.
    fn put(&self, m: &Manifest) {
        for (path, text) in m.render() {
            self.write(path, text.as_bytes());
        }
    }
    /// The manifest the head commit holds, read from its two files.
    fn manifest_at_head(&self) -> Option<Manifest> {
        Manifest::read(&GitRepo::discover(self.path()).unwrap().commit_tree(&self.head()).unwrap()).unwrap()
    }
}

/// T12: the watermark is the newest manifest version in the default branch's history, found by content, whatever route
/// carried it there, and `.knowledge/` deleted keeps it.
#[test]
fn watermark_found_after_squash_and_rebase() {
    let r = Repo::new();
    r.write("a.txt", b"a\n");
    r.commit(1, "base");
    // V1 through a merge commit.
    r.git(2, &["checkout", "-q", "-b", "s1"]);
    r.write(MANIFEST_PATH, manifest(1).as_bytes());
    r.commit(2, "job 1");
    r.git(3, &["checkout", "-q", "main"]);
    r.write("a.txt", b"b\n");
    r.commit(3, "person");
    r.git(4, &["merge", "-q", "--no-ff", "-m", "merge 1", "s1"]);
    // V2 through a squash.
    r.git(5, &["checkout", "-q", "-b", "s2"]);
    r.write(MANIFEST_PATH, manifest(2).as_bytes());
    r.commit(5, "job 2");
    r.git(6, &["checkout", "-q", "main"]);
    r.git(6, &["merge", "-q", "--squash", "s2"]);
    r.commit(6, "squash 2");
    // V3 through a rebase.
    r.git(7, &["checkout", "-q", "-b", "s3"]);
    r.write(MANIFEST_PATH, manifest(3).as_bytes());
    r.commit(7, "job 3");
    r.git(8, &["checkout", "-q", "main"]);
    r.write("a.txt", b"c\n");
    r.commit(8, "person");
    r.git(9, &["checkout", "-q", "s3"]);
    r.git(9, &["rebase", "-q", "main"]);
    r.git(9, &["checkout", "-q", "main"]);
    r.git(9, &["merge", "-q", "--ff-only", "s3"]);
    // V4: the job's commit carried on a person's branch and taken out there before the branch merged.
    r.git(10, &["checkout", "-q", "-b", "s4"]);
    r.write(MANIFEST_PATH, manifest(4).as_bytes());
    r.commit(10, "job 4");
    r.git(11, &["checkout", "-q", "-b", "person"]);
    r.write(MANIFEST_PATH, manifest(3).as_bytes());
    r.commit(11, "take it out");
    r.git(12, &["checkout", "-q", "main"]);
    r.write("a.txt", b"d\n");
    r.commit(12, "person");
    r.git(13, &["merge", "-q", "--no-ff", "-m", "merge person", "person"]);
    // A person deletes `.knowledge/`.
    r.git(14, &["rm", "-q", "-r", ".knowledge"]);
    r.commit(14, "delete");

    let report = r.report();
    // Newest first, each once: V3 put back on the person's branch (day 11), V4 (day 10), V2 (the squash), V1 (the merge).
    assert_eq!(report.versions, vec![read(3), read(4), read(2), read(1)]);
    assert!(!report.versions_cut);
    assert!(report.records.is_empty());
}

/// Every version in the history is reported, not only the head's: a revert puts V1 back at the head, and V2, which
/// the default branch held, is still reported.
#[test]
fn report_lists_every_version_after_revert() {
    let r = Repo::new();
    r.write(MANIFEST_PATH, manifest(1).as_bytes());
    r.commit(1, "sync 1");
    r.write(MANIFEST_PATH, manifest(2).as_bytes());
    r.commit(2, "sync 2");
    r.git(3, &["revert", "--no-edit", "HEAD"]);
    assert_eq!(r.report().versions, vec![read(1), read(2)]);
}

/// Only the manifest file itself is a version: from whatever directory the repository is found, and never a file
/// under a directory a person named like it.
#[test]
fn report_reads_only_the_manifest_file() {
    let r = Repo::new();
    r.write("sub/a.txt", b"a\n");
    r.write(MANIFEST_PATH, manifest(1).as_bytes());
    r.commit(1, "sync 1");
    r.git(2, &["rm", "-q", MANIFEST_PATH]);
    r.write(&format!("{MANIFEST_PATH}/inner.json"), manifest(9).as_bytes());
    r.commit(2, "a directory named like the manifest");
    let head = r.head();
    for start in [r.path().to_owned(), r.path().join("sub")] {
        let report = read_branch(&GitRepo::discover(&start).unwrap(), &head).unwrap();
        assert_eq!(report.versions, vec![read(1)], "found from {}", start.display());
    }
}

/// From any start directory, where the repository names its work tree: git then reads a path from the start directory,
/// unless the path says it is from the top, and a submodule's checkout always names its own.
#[test]
fn report_finds_the_manifest_from_a_subdirectory_of_a_named_work_tree() {
    let r = Repo::new();
    r.write("sub/a.txt", b"a\n");
    r.write(MANIFEST_PATH, manifest(1).as_bytes());
    r.commit(1, "sync 1");
    let top = r.path().to_str().unwrap().to_owned();
    r.git(1, &["config", "core.worktree", &top]);
    let head = r.head();
    let report = read_branch(&GitRepo::discover(&r.path().join("sub")).unwrap(), &head).unwrap();
    assert_eq!(report.versions, vec![read(1)], "core.worktree set, found from sub");

    let sup = Repo::new();
    sup.write("x.txt", b"x\n");
    sup.commit(2, "base");
    let url = format!("file://{}", r.path().display());
    sup.git(2, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", &url, "sm"]);
    let sm = sup.path().join("sm");
    let sm_head = Oid::from_hex(git_at(&sm, 2, &["rev-parse", "HEAD"]).trim()).unwrap();
    assert_eq!(sm_head, head);
    let report = read_branch(&GitRepo::discover(&sm.join("sub")).unwrap(), &sm_head).unwrap();
    assert_eq!(report.versions, vec![read(1)], "a submodule's checkout, found from sm/sub");
}

/// The same, with `diff.relative` set in the repository's config: paths stay from the top, so no version is lost.
#[test]
fn report_reads_paths_from_the_top_whatever_diff_relative_says() {
    let r = Repo::new();
    r.write("sub/a.txt", b"a\n");
    r.write(MANIFEST_PATH, manifest(1).as_bytes());
    r.commit(1, "sync 1");
    let top = r.path().to_str().unwrap().to_owned();
    r.git(1, &["config", "core.worktree", &top]);
    r.git(1, &["config", "diff.relative", "true"]);
    let report = read_branch(&GitRepo::discover(&r.path().join("sub")).unwrap(), &r.head()).unwrap();
    assert_eq!(report.versions, vec![read(1)]);
}

/// A manifest a root commit added is a version, whatever `log.showRoot` says (a history collapsed into one commit, a
/// repository made from a template).
#[test]
fn report_lists_a_version_a_root_commit_added() {
    let r = Repo::new();
    r.write(MANIFEST_PATH, manifest(1).as_bytes());
    r.commit(1, "sync 1");
    r.git(1, &["config", "log.showRoot", "false"]);
    assert_eq!(r.report().versions, vec![read(1)]);
}

/// D5: each commit's manifest against each parent, so a merge whose manifest neither parent holds (resolved by hand)
/// is a version.
#[test]
fn report_lists_a_version_only_a_merge_holds() {
    let r = Repo::new();
    r.write(MANIFEST_PATH, manifest(1).as_bytes());
    r.commit(1, "sync 1");
    r.git(2, &["checkout", "-q", "-b", "side"]);
    r.write(MANIFEST_PATH, manifest(3).as_bytes());
    r.commit(2, "side's sync 3");
    r.git(3, &["checkout", "-q", "main"]);
    r.write(MANIFEST_PATH, manifest(2).as_bytes());
    r.commit(3, "sync 2");
    r.git(4, &["merge", "-q", "-s", "ours", "--no-commit", "side"]);
    r.write(MANIFEST_PATH, manifest(4).as_bytes());
    r.commit(4, "merge side, the manifest resolved by hand");
    assert_eq!(r.report().versions, vec![read(4), read(2), read(3), read(1)]);
}

/// D6: past the bound the newest versions are listed and the report says it is cut; at the bound it is whole.
#[test]
fn versions_past_the_bound_are_cut_and_said_so() {
    let r = Repo::new();
    for n in 1..=3 {
        r.write(MANIFEST_PATH, manifest(n).as_bytes());
        r.commit(n, &format!("sync {n}"));
    }
    let repo = GitRepo::discover(r.path()).unwrap();
    let head = r.head();
    let cut = read_branch_bounded(&repo, &head, 2).unwrap();
    assert_eq!((cut.versions, cut.versions_cut), (vec![read(3), read(2)], true));
    let whole = read_branch_bounded(&repo, &head, 3).unwrap();
    assert_eq!((whole.versions, whole.versions_cut), (vec![read(3), read(2), read(1)], false));
}

/// `log.follow` in the repository's config would show the commit that renamed a file into the manifest's place as a
/// rename and lose the version it added.
#[test]
fn report_ignores_the_callers_log_follow() {
    let r = Repo::new();
    r.write(".knowledge/old.json", manifest(1).as_bytes());
    r.write("a.txt", b"a\n");
    r.commit(1, "before");
    r.git(2, &["mv", ".knowledge/old.json", MANIFEST_PATH]);
    r.commit(2, "renamed into place");
    r.write(MANIFEST_PATH, manifest(2).as_bytes());
    r.commit(3, "sync 2");
    r.git(3, &["config", "log.follow", "true"]);
    assert_eq!(r.report().versions, vec![read(2), read(1)]);
}

/// A caller's `GIT_LITERAL_PATHSPECS` would read the path's magic as part of a file name and find no version. The
/// variable is set only for a second run of this test in a child process, so no other test sees it.
#[test]
fn report_ignores_the_callers_literal_pathspecs() {
    const NAME: &str = "report_ignores_the_callers_literal_pathspecs";
    if std::env::var_os("GIT_LITERAL_PATHSPECS").is_none() {
        let out = Command::new(std::env::current_exe().unwrap())
            .args([NAME, "--exact", "--test-threads=1"])
            .env("GIT_LITERAL_PATHSPECS", "1")
            .output()
            .unwrap();
        let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && said.contains("test result: ok. 1 passed"), "the run with the variable set: {said}");
        return;
    }
    let r = Repo::new();
    r.write(MANIFEST_PATH, manifest(1).as_bytes());
    r.commit(1, "sync 1");
    assert_eq!(r.report().versions, vec![read(1)]);
}

/// A link committed at the manifest's path is no version, and the versions before it still are.
#[test]
fn report_reads_no_link_at_the_manifest_path_as_a_version() {
    let r = Repo::new();
    r.write(MANIFEST_PATH, manifest(1).as_bytes());
    r.commit(1, "sync 1");
    std::fs::remove_file(r.path().join(MANIFEST_PATH)).unwrap();
    std::os::unix::fs::symlink("records", r.path().join(MANIFEST_PATH)).unwrap();
    r.commit(2, "a link at the manifest's path");
    assert_eq!(r.report().versions, vec![read(1)]);
}

/// A record file's hash is of its blob at the tip commit, never of the working tree: not a CRLF checkout, not an edit
/// left uncommitted; a formatter's rewrite carried in by a merge is the tip's blob, so its hash is that blob's.
#[test]
fn hash_of_head_blob_not_worktree() {
    let r = Repo::new();
    let lf = record(ID_A, "Queue", "Why.\nMore.");
    let path = format!(".knowledge/records/{ID_A}-queue.md");
    r.write(".gitattributes", b"*.md text eol=crlf\n");
    r.write(&path, lf.as_bytes());
    r.commit(1, "record");
    std::fs::remove_file(r.path().join(&path)).unwrap();
    r.git(1, &["checkout", "--", &path]);
    let on_disk = std::fs::read(r.path().join(&path)).unwrap();
    assert!(on_disk.windows(2).any(|w| w == b"\r\n"), "the checkout must hold CRLF line ends for this test to mean anything");
    assert_eq!(hashes(&r.report()), vec![(ID_A.to_owned(), sha(lf.as_bytes()))]);

    r.write(&path, record(ID_A, "Queue", "Edited here, not committed.").as_bytes());
    assert_eq!(hashes(&r.report()), vec![(ID_A.to_owned(), sha(lf.as_bytes()))]);

    r.git(2, &["checkout", "-q", "--", &path]);
    r.git(2, &["checkout", "-q", "-b", "fmt"]);
    let rewritten = record(ID_A, "Queue", "Why.  \nMore.  ");
    r.write(&path, rewritten.as_bytes());
    r.commit(2, "format");
    r.git(3, &["checkout", "-q", "main"]);
    r.git(3, &["merge", "-q", "--no-ff", "-m", "merge format", "fmt"]);
    assert_eq!(hashes(&r.report()), vec![(ID_A.to_owned(), sha(rewritten.as_bytes()))]);
}

/// N13, R522-79: the report carries ids and hashes, never a file's words or a person's file names; a file with no id to
/// read, a non-record entry and a link are not reported.
#[test]
fn report_carries_ids_and_hashes_only() {
    let r = Repo::new();
    let ours = record(ID_A, "Plumbago queue choice", "Zanzibar reason.");
    let theirs = record(ID_B, "Wisteria note", "Kumquat detail.");
    r.write(&format!(".knowledge/records/{ID_A}-plumbago-queue-choice.md"), ours.as_bytes());
    r.write(&format!("svc/.knowledge/records/{ID_B}-wisteria-note.md"), theirs.as_bytes());
    r.write(".knowledge/records/broken-marigold.md", b"no front matter, Marigold\n");
    r.write(".knowledge/records/notes-lantana.txt", b"Lantana\n");
    r.write(MANIFEST_PATH, manifest(1).as_bytes());
    std::os::unix::fs::symlink(format!("{ID_A}-plumbago-queue-choice.md"), r.path().join(".knowledge/records/link-oleander.md")).unwrap();
    // A folder git holds as a link is never followed (#1004): its records are not reported a second time.
    std::fs::create_dir_all(r.path().join("lib")).unwrap();
    std::os::unix::fs::symlink("../svc/.knowledge", r.path().join("lib/.knowledge")).unwrap();
    r.commit(1, "records");

    let report = r.report();
    let mut want = vec![(ID_A.to_owned(), sha(ours.as_bytes())), (ID_B.to_owned(), sha(theirs.as_bytes()))];
    want.sort();
    assert_eq!(hashes(&report), want);
    assert_eq!(report.versions, vec![read(1)]);

    let json = serde_json::to_string(&report).unwrap();
    for word in ["lumbago", "Zanzibar", "isteria", "Kumquat", "arigold", "antana", "oleander", ".knowledge", "svc", "queue"] {
        assert!(!json.contains(word), "the report carries {word:?}: {json}");
    }
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    let keys = |o: &serde_json::Value| o.as_object().unwrap().keys().cloned().collect::<BTreeSet<String>>();
    assert_eq!(keys(&v), ["commit", "records", "versions", "versions_cut"].map(String::from).into());
    for rec in v["records"].as_array().unwrap() {
        assert_eq!(keys(rec), ["id", "sha256"].map(String::from).into());
    }
}

/// T12 ("the reference job fetches the history it needs"): a shallow history is refused, never read as the whole.
#[test]
fn report_refuses_shallow_clone() {
    let src = Repo::new();
    src.write(MANIFEST_PATH, manifest(1).as_bytes());
    src.commit(1, "sync 1");
    src.write(MANIFEST_PATH, manifest(2).as_bytes());
    src.commit(2, "sync 2");
    let dst = tempfile::tempdir().unwrap();
    let url = format!("file://{}", src.path().display());
    git_at(dst.path(), 3, &["clone", "-q", "--depth", "1", &url, "c"]);
    let c = dst.path().join("c");
    let repo = GitRepo::discover(&c).unwrap();
    let head = Oid::from_hex(git_at(&c, 3, &["rev-parse", "HEAD"]).trim()).unwrap();
    assert!(matches!(read_branch(&repo, &head), Err(ReportError::Shallow)));

    git_at(&c, 3, &["fetch", "-q", "--unshallow"]);
    assert_eq!(read_branch(&repo, &head).unwrap().versions, vec![read(2), read(1)]);
}

/// The reference job's clone has the whole history and no blobs: the old manifest's and the records' blobs are fetched
/// when read.
#[test]
fn report_reads_blobless_clone() {
    let src = Repo::new();
    src.git(1, &["config", "uploadpack.allowFilter", "true"]);
    src.git(1, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
    let rec = record(ID_A, "Queue", "Why.");
    src.write(MANIFEST_PATH, manifest(1).as_bytes());
    src.write(&format!(".knowledge/records/{ID_A}-queue.md"), rec.as_bytes());
    src.commit(1, "sync 1");
    src.write(MANIFEST_PATH, manifest(2).as_bytes());
    src.commit(2, "sync 2");
    let dst = tempfile::tempdir().unwrap();
    let url = format!("file://{}", src.path().display());
    git_at(dst.path(), 3, &["clone", "-q", "--filter=blob:none", "--no-checkout", &url, "c"]);
    let c = dst.path().join("c");
    let v1 = format!("{}:{MANIFEST_PATH}", git_at(&c, 3, &["rev-parse", "HEAD~1"]).trim());
    let v1 = git_at(&c, 3, &["rev-parse", &v1]);
    let held = command(&c, 3, &["cat-file", "-e", v1.trim()]).env("GIT_NO_LAZY_FETCH", "1").output().unwrap();
    assert!(!held.status.success(), "the clone must not hold the old manifest's blob for this test to mean anything");

    let head = Oid::from_hex(git_at(&c, 3, &["rev-parse", "HEAD"]).trim()).unwrap();
    let report = read_branch(&GitRepo::discover(&c).unwrap(), &head).unwrap();
    assert_eq!(report.versions, vec![read(2), read(1)]);
    assert_eq!(hashes(&report), vec![(ID_A.to_owned(), sha(rec.as_bytes()))]);
}

/// D6: more record files than one pass reads is refused, never cut: a cut list would read as deletions.
#[test]
fn report_refuses_more_record_files_than_one_pass_reads() {
    let r = Repo::new();
    let body = record(ID_A, "T", "Why.");
    let mut stream = format!(
        "blob\nmark :1\ndata {}\n{body}\ncommit refs/heads/main\ncommitter t <t@example.invalid> 1767268800 +0000\ndata 1\nx\n",
        body.len()
    );
    for i in 0..=RECORDS_PER_PASS {
        stream.push_str(&format!("M 100644 :1 .knowledge/records/r{i:06}.md\n"));
    }
    let mut child = command(r.path(), 1, &["fast-import", "--quiet"]).stdin(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(stream.as_bytes()).unwrap();
    assert!(child.wait().unwrap().success());
    let got = read_branch(&GitRepo::discover(r.path()).unwrap(), &r.head());
    assert!(matches!(got, Err(ReportError::TooManyRecords)), "{got:?}");
}

/// N14 (the job's half): the manifest is a pure function of its fields, written as two files, its identity and its
/// records list (D17), records in byte order of path; `parse` takes back exactly what `render` writes and nothing else.
/// A records file is its write's: one that carries another write id, or another schema, is refused (D17).
#[test]
fn manifest_is_deterministic() {
    let rec = |id: &str, path: &str, c: char| ManifestRecord { id: id.to_owned(), path: path.to_owned(), sha256: c.to_string().repeat(64) };
    let a = rec(ID_A, ".knowledge/records/k3v9q2x7m1ab-a.md", 'a');
    let b = rec(ID_B, "svc/.knowledge/records/m4n5p6q7r8st-b.md", 'b');
    let m = |records| Manifest { knowledge_sync: 1, watermark: Watermark { row: 7, chain: "c".repeat(64) }, write_id: "d".repeat(32), records };
    let one = m(vec![a.clone(), b.clone()]);
    let two = m(vec![b, a]);
    let (c, d, sa, sb) = ("c".repeat(64), "d".repeat(32), "a".repeat(64), "b".repeat(64));
    let identity = format!(
        "{{\n  \"knowledge_sync\": 1,\n  \"watermark\": {{\n    \"row\": 7,\n    \"chain\": \"{c}\"\n  }},\n  \"write_id\": \"{d}\"\n}}\n"
    );
    let records = format!(
        "{{\n  \"knowledge_sync\": 1,\n  \"write_id\": \"{d}\",\n  \"records\": [\n    {{\n      \"id\": \"{ID_A}\",\n      \"path\": \".knowledge/records/k3v9q2x7m1ab-a.md\",\n      \"sha256\": \"{sa}\"\n    }},\n    {{\n      \"id\": \"{ID_B}\",\n      \"path\": \"svc/.knowledge/records/m4n5p6q7r8st-b.md\",\n      \"sha256\": \"{sb}\"\n    }}\n  ]\n}}\n"
    );
    let want = [(MANIFEST_PATH, identity.clone()), (RECORDS_PATH, records.clone())];
    assert_eq!(one.render(), want);
    assert_eq!(two.render(), want);
    assert_eq!(Manifest::parse(identity.as_bytes(), records.as_bytes()), Some(one));

    let bad_identity = [
        identity.replace("\"knowledge_sync\": 1", "\"knowledge_sync\": 2"),
        identity.replace("\"row\": 7", "\"row\": 0"),
        identity.replace(&c, &"c".repeat(63)),
        identity.replace(&c, &"C".repeat(64)),
        identity.replace(&d, &"d".repeat(31)),
        identity.replace(&d, &"e".repeat(32)),
        identity.replace("\"write_id\"", "\"records\": [],\n  \"write_id\""),
    ];
    let bad_records = [
        records.replace("\"knowledge_sync\": 1", "\"knowledge_sync\": 2"),
        records.replace(&d, &"e".repeat(32)),
        records.replace(&d, &"d".repeat(31)),
        records.replace(&format!("\"id\": \"{ID_A}\""), "\"id\": \"k3v9q2x7m1a!\""),
        records.replace(&format!("\"id\": \"{ID_A}\""), "\"id\": \"0000q2x7m1ab\""),
        records.replace(".knowledge/records/k3v9q2x7m1ab-a.md", "notes/k3v9q2x7m1ab-a.md"),
        records.replace(".knowledge/records/k3v9q2x7m1ab-a.md", ".knowledge/records/../../a.md"),
        records.replace(".knowledge/records/k3v9q2x7m1ab-a.md", "/.knowledge/records/k3v9q2x7m1ab-a.md"),
        records.replace(".knowledge/records/k3v9q2x7m1ab-a.md", ".knowledge/records/k3v9q2x7m1ab-a.txt"),
        records.replace(&sa, "not-a-hash"),
        records.replace("\"records\": [", "\"extra\": 1,\n  \"records\": ["),
        records.replace("\"write_id\"", &format!("\"watermark\": {{\"row\": 7, \"chain\": \"{c}\"}},\n  \"write_id\"")),
        identity.clone(),
        String::new(),
    ];
    for text in bad_identity {
        assert_ne!(text, identity);
        assert_eq!(Manifest::parse(text.as_bytes(), records.as_bytes()), None, "identity: {text}");
    }
    for text in bad_records {
        assert_ne!(text, records);
        assert_eq!(Manifest::parse(identity.as_bytes(), text.as_bytes()), None, "records: {text}");
    }
}

/// D17: the identity and the records list are one write in two files. The records file carries its write's id, so a
/// commit holding the identity of one write beside the records file of another (a write that put one file and not the
/// other, a merge that took each from a different side), or either file without the other, is refused, as a bad
/// manifest is; the job writes both in one commit.
#[test]
fn manifest_files_are_read_together_from_one_commit() {
    let r = Repo::new();
    let rec = |n: u32| vec![ManifestRecord { id: ID_A.to_owned(), path: format!(".knowledge/records/{ID_A}-take{n}.md"), sha256: sha(n.to_string().as_bytes()) }];
    let (one, two) = (write(1, rec(1)), write(2, rec(2)));
    assert_eq!(one.render().map(|(p, _)| p), [MANIFEST_PATH, RECORDS_PATH]);
    r.put(&one);
    r.commit(1, "sync 1");
    assert_eq!(r.manifest_at_head(), Some(one));

    let [(_, identity), (_, records)] = two.render();
    r.write(MANIFEST_PATH, identity.as_bytes());
    r.commit(2, "write 2's identity alone");
    assert_eq!(r.manifest_at_head(), None, "write 2's identity beside write 1's records");
    r.write(RECORDS_PATH, records.as_bytes());
    r.commit(3, "write 2's records too");
    assert_eq!(r.manifest_at_head(), Some(two));

    std::fs::remove_file(r.path().join(RECORDS_PATH)).unwrap();
    r.commit(4, "the records file deleted");
    assert_eq!(r.manifest_at_head(), None, "no records file");
    r.write(RECORDS_PATH, records.as_bytes());
    std::fs::remove_file(r.path().join(MANIFEST_PATH)).unwrap();
    r.commit(5, "the identity file deleted");
    assert_eq!(r.manifest_at_head(), None, "no identity file");
    r.write(MANIFEST_PATH, identity.as_bytes());
    std::fs::remove_file(r.path().join(RECORDS_PATH)).unwrap();
    std::os::unix::fs::symlink("sync.json", r.path().join(RECORDS_PATH)).unwrap();
    r.commit(6, "a link at the records file's path");
    assert_eq!(r.manifest_at_head(), None, "a link is no records file");
}

/// M6 (D17), the memory a report holds for versions: a version is the identity file alone, and its bytes do not grow
/// with the records. The same text for 5,000 records as for none, at most 256 bytes at the largest row, so
/// `VERSIONS_MAX` versions hold about 1 MiB however large the copy (with the list in the file, 5,000 records and 1,000
/// versions held about 1 GB). No peak-memory test: the crate has no allocator hook and a process's resident size is not
/// a stable reading; this test and `versions_fetch_the_identity_file_only` pin the cause.
#[test]
fn identity_file_holds_no_records() {
    let m = |n: usize| Manifest {
        knowledge_sync: 1,
        watermark: Watermark { row: i64::MAX, chain: "c".repeat(64) },
        write_id: "d".repeat(32),
        records: (0..n)
            .map(|i| ManifestRecord { id: ID_A.to_owned(), path: format!(".knowledge/records/{ID_A}-r{i:05}.md"), sha256: "a".repeat(64) })
            .collect(),
    };
    let [(_, none), _] = m(0).render();
    let [(path, many), (_, list)] = m(5_000).render();
    assert_eq!(path, MANIFEST_PATH);
    assert!(many == none, "the identity file grows with the records: {} bytes for 5,000, {} for none", many.len(), none.len());
    assert!(many.len() <= 256, "{} bytes: {many}", many.len());
    assert!(list.len() > 5_000 * 100, "the records are in their own file");
}

/// M6 (D17): the reference job's clone has the whole history and no blobs (D8), and each run reads every manifest
/// version in it. Only the identity file is a version: no past records list is fetched, and each version fetched is
/// the identity alone. What the clone holds after the report: each version's identity, the tip's records file (it
/// names a record file's id, D14) and the tip's record files; nothing else.
#[test]
fn versions_fetch_the_identity_file_only() {
    let src = Repo::new();
    src.git(1, &["config", "uploadpack.allowFilter", "true"]);
    src.git(1, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
    let path = format!(".knowledge/records/{ID_A}-queue.md");
    for n in 1..=3u32 {
        let records = (0..50)
            .map(|i| ManifestRecord { id: ID_A.to_owned(), path: format!(".knowledge/records/{ID_A}-r{i:03}.md"), sha256: sha(format!("{n}-{i}").as_bytes()) })
            .collect();
        src.write(&path, record(ID_A, "Queue", &format!("Why, take {n}.")).as_bytes());
        src.put(&write(n, records));
        src.commit(n, &format!("sync {n}"));
    }
    let dst = tempfile::tempdir().unwrap();
    let url = format!("file://{}", src.path().display());
    git_at(dst.path(), 4, &["clone", "-q", "--filter=blob:none", "--no-checkout", &url, "c"]);
    let c = dst.path().join("c");
    let quiet = |args: &[&str]| {
        let out = command(&c, 4, args).env("GIT_NO_LAZY_FETCH", "1").output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    };
    let held = || -> BTreeSet<String> {
        quiet(&["cat-file", "--batch-all-objects", "--batch-check=%(objecttype) %(objectname)"])
            .lines()
            .filter_map(|l| l.strip_prefix("blob ").map(str::to_owned))
            .collect()
    };
    assert_eq!(held(), BTreeSet::new(), "the clone must hold no blob for this test to mean anything");

    let head = Oid::from_hex(quiet(&["rev-parse", "HEAD"]).trim()).unwrap();
    let report = read_branch(&GitRepo::discover(&c).unwrap(), &head).unwrap();
    assert_eq!(report.versions, vec![read(3), read(2), read(1)]);

    let at = |rev: &str, p: &str| quiet(&["rev-parse", &format!("{rev}:{p}")]).trim().to_owned();
    let identities: Vec<String> = (0..3).map(|k| at(&format!("HEAD~{k}"), MANIFEST_PATH)).collect();
    let mut want: BTreeSet<String> = identities.iter().cloned().collect();
    want.insert(at("HEAD", RECORDS_PATH));
    want.insert(at("HEAD", &path));
    assert_eq!(held(), want, "the identities, the tip's records file and the tip's record file");
    for o in &identities {
        let size: usize = quiet(&["cat-file", "-s", o]).trim().parse().unwrap();
        assert!(size <= 256, "a version of {size} bytes");
    }
}

/// D17: neither manifest file is a record: both lie outside every folder's `records/`, so the evaluator neither reads
/// them nor reports them as entries it ignored.
#[test]
fn manifest_files_are_never_records() {
    assert_eq!(scope_of(MANIFEST_PATH), None);
    assert_eq!(scope_of(RECORDS_PATH), None);
    let path = format!(".knowledge/records/{ID_A}-queue.md");
    let text = record(ID_A, "Queue", "Why.");
    let mut t = MemTree::new();
    for (p, body) in write(1, vec![ManifestRecord { id: ID_A.to_owned(), path: path.clone(), sha256: sha(text.as_bytes()) }]).render() {
        t.file(p, body);
    }
    t.file(&path, &text);
    let s = status(&t).unwrap();
    assert_eq!(s.records.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(), [path.as_str()]);
    assert!(s.folders.iter().all(|f| f.ignored.is_empty()), "{:?}", s.folders.iter().map(|f| &f.ignored).collect::<Vec<_>>());
}

/// N13 ("an edited manifest changes nothing") and R10 ("an edited watermark refuses"), the job's half: a version is
/// read from its identity keys alone; an edit elsewhere leaves it as it was, and one that leaves no identity to read is
/// unreadable, named by its bytes' hash.
#[test]
fn manifest_version_reads_identity_only() {
    let base = manifest(5);
    assert_eq!(Version::of(base.as_bytes()), read(5));
    let elsewhere = base.replace("\"knowledge_sync\": 1,", "\"knowledge_sync\": 1,\n  \"records\": [{\"note\": \"mine\"}],\n  \"x-person\": true,");
    assert_ne!(elsewhere, base);
    assert_eq!(Version::of(elsewhere.as_bytes()), read(5));
    let unreadable = [
        base.replace("\"row\": 5", "\"row\": \"5\""),
        base.replace("\"row\": 5", "\"row\": -5"),
        base.replace(&"c".repeat(64), &"c".repeat(40)),
        base.replace(&format!("{:032x}", 5), "five"),
        base.replace("\"knowledge_sync\": 1", "\"knowledge_sync\": 2"),
        base.replace('}', ""),
        String::new(),
    ];
    for text in unreadable {
        assert_eq!(Version::of(text.as_bytes()), Version::Unreadable { sha256: sha(text.as_bytes()) }, "{text}");
    }
}

/// Decision 164 (T12): each write of the manifest carries a fresh write id, 32 lower-case hex, never from a counter or a
/// clock: either keeps one end of the id fixed across 64 draws (a counter starts again in each CI run, so every run's
/// first write would carry one id). A false failure needs a 32-bit collision among 64 draws.
#[test]
fn write_id_is_fresh() {
    let ids: BTreeSet<String> = (0..64).map(|_| mint_write_id().unwrap()).collect();
    assert_eq!(ids.len(), 64);
    for id in &ids {
        assert!(id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)), "{id}");
    }
    let heads: BTreeSet<&str> = ids.iter().map(|i| &i[..8]).collect();
    let tails: BTreeSet<&str> = ids.iter().map(|i| &i[24..]).collect();
    assert_eq!((heads.len(), tails.len()), (64, 64), "{ids:?}");
}

/// E3 through the report (the model's `Obs`): a record file an edit left invalid is still at the head, so the report lists
/// it by its id and the hash of its bytes, whatever its content; never as missing, which the server would read as deleted
/// while the file and its words stay. The id is the front matter's, read from its `id` key alone; where none can be
/// read, the one the tip's manifest lists for that path (the file DocBrain wrote); where neither names one, no item is
/// named and the file is not reported.
#[test]
fn report_lists_a_record_file_an_edit_left_invalid() {
    let r = Repo::new();
    let path = format!(".knowledge/records/{ID_A}-queue.md");
    let good = record(ID_A, "Queue", "Why.");
    let listed = Manifest {
        knowledge_sync: 1,
        watermark: Watermark { row: 1, chain: "c".repeat(64) },
        write_id: "d".repeat(32),
        records: vec![ManifestRecord { id: ID_A.to_owned(), path: path.clone(), sha256: sha(good.as_bytes()) }],
    };
    r.write(&path, good.as_bytes());
    r.put(&listed);
    r.commit(1, "sync 1");
    assert_eq!(hashes(&r.report()), vec![(ID_A.to_owned(), sha(good.as_bytes()))]);

    let edits = [
        ("double quotes", good.replace("kind: 'decision'", "kind: \"decision\"")),
        ("conflict markers", record(ID_A, "Queue", "<<<<<<< HEAD\nWhy.\n=======\nWhy not.\n>>>>>>> side")),
        ("over 64 KiB", record(ID_A, "Queue", &"Why. ".repeat(14_000))),
        ("a zero-width space", record(ID_A, "Qu\u{200b}eue", "Why.")),
        ("the id double-quoted, a comment after it", good.replace(&format!("id: '{ID_A}'"), &format!("id: \"{ID_A}\" # kept"))),
        ("no front matter left: the manifest names it", "Why, with the header gone.\n".to_owned()),
    ];
    for (day, (what, text)) in (2..).zip(edits) {
        assert_ne!(text, good, "{what}");
        r.write(&path, text.as_bytes());
        r.commit(day, what);
        assert_eq!(hashes(&r.report()), vec![(ID_A.to_owned(), sha(text.as_bytes()))], "{what}");
    }

    // With no manifest to name it, the front matter's id alone; conflict markers around the id name both records.
    r.git(20, &["rm", "-q", MANIFEST_PATH, RECORDS_PATH]);
    let quoted = good.replace("kind: 'decision'", "kind: \"decision\"");
    r.write(&path, quoted.as_bytes());
    r.commit(20, "the manifest deleted, the file still invalid");
    assert_eq!(hashes(&r.report()), vec![(ID_A.to_owned(), sha(quoted.as_bytes()))], "the front matter's id alone");
    let both = format!(
        "---\nknowledge: 1\n<<<<<<< HEAD\nid: '{ID_A}'\n=======\nid: '{ID_B}'\n>>>>>>> side\nkind: 'decision'\ntitle: 'Queue'\n---\nWhy.\n"
    );
    r.write(&path, both.as_bytes());
    r.commit(21, "a conflict around the id");
    assert_eq!(hashes(&r.report()), vec![(ID_A.to_owned(), sha(both.as_bytes())), (ID_B.to_owned(), sha(both.as_bytes()))]);
    r.write(&path, b"Why, with the header gone.\n");
    r.commit(22, "the header gone too");
    assert_eq!(hashes(&r.report()), Vec::<(String, String)>::new(), "neither the file nor the tip's manifest names an id");
}

/// D7: a newer schema's record is reported by its id, and two files with one id are each reported.
#[test]
fn report_lists_a_newer_schemas_record_and_each_duplicate() {
    let r = Repo::new();
    let newer = format!("---\nknowledge: 2\nid: '{ID_A}'\nkind: 'decision'\ntitle: 'Queue'\n---\nWhy.\n");
    let one = record(ID_B, "Note", "One.");
    let two = record(ID_B, "Note", "Two.");
    r.write(".knowledge/records/a-newer.md", newer.as_bytes());
    r.write(".knowledge/records/b-one.md", one.as_bytes());
    r.write(".knowledge/records/b-two.md", two.as_bytes());
    r.commit(1, "records");
    let mut want = vec![
        (ID_A.to_owned(), sha(newer.as_bytes())),
        (ID_B.to_owned(), sha(one.as_bytes())),
        (ID_B.to_owned(), sha(two.as_bytes())),
    ];
    want.sort();
    assert_eq!(hashes(&r.report()), want);
}

/// N13, R522-79, the server's side: the report's types, read back, take ids and hashes only, so a report whose fields
/// carry any other text is refused whole and no file's words reach the server through it. The golden string pins the
/// wire shape (D10).
#[test]
fn report_read_back_refuses_anything_but_ids_and_hashes() {
    let (commit, chain, write_id, blob, rec) = ("e".repeat(40), "c".repeat(64), "d".repeat(32), "b".repeat(64), "a".repeat(64));
    let golden = format!(
        "{{\"commit\":\"{commit}\",\"versions\":[{{\"as\":\"read\",\"watermark\":{{\"row\":3,\"chain\":\"{chain}\"}},\"write_id\":\"{write_id}\"}},{{\"as\":\"unreadable\",\"sha256\":\"{blob}\"}}],\"versions_cut\":false,\"records\":[{{\"id\":\"{ID_A}\",\"sha256\":\"{rec}\"}}]}}"
    );
    let want = BranchReport {
        commit: commit.clone(),
        versions: vec![
            Version::Read { watermark: Watermark { row: 3, chain: chain.clone() }, write_id: write_id.clone() },
            Version::Unreadable { sha256: blob.clone() },
        ],
        versions_cut: false,
        records: vec![RecordHash { id: ID_A.to_owned(), sha256: rec.clone() }],
    };
    assert_eq!(serde_json::to_string(&want).unwrap(), golden);
    assert_eq!(serde_json::from_str::<BranchReport>(&golden).unwrap(), want);

    let bad = [
        golden.replace(&format!("\"id\":\"{ID_A}\""), "\"id\":\"Zanzibar reason\""),
        golden.replace(&format!("\"id\":\"{ID_A}\""), "\"id\":\"0000q2x7m1ab\""),
        golden.replace(&rec, &"a".repeat(63)),
        golden.replace(&rec, "Kumquat detail"),
        golden.replace(&blob, &"B".repeat(64)),
        golden.replace(&chain, &"C".repeat(64)),
        golden.replace(&write_id, "five"),
        golden.replace("\"row\":3", "\"row\":0"),
        golden.replace(&commit, "main"),
    ];
    for text in bad {
        assert_ne!(text, golden);
        assert!(serde_json::from_str::<BranchReport>(&text).is_err(), "{text}");
    }
}
