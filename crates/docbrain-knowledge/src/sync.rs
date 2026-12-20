// SPDX-License-Identifier: MIT
//! The `.knowledge/` copy's manifest, and what the sync job reports of a branch (#522 design T12, T13; R522-79,
//! R522-100). The server never reads the repository: each run the job first reports what it sees, read only. Every
//! version of the manifest in the branch's history, found by content, and the branch's record files, each id with the
//! hash of its blob at the branch's tip. The report carries ids and hashes, never a file's words or a person's file
//! names, so nothing in `.knowledge/` enters DocBrain.

use std::collections::HashMap;

use serde::{Deserialize, Deserializer, Serialize};

use crate::bounds::{RECORD_FILE_MAX, RECORDS_PER_PASS};
use crate::folder::{is_record, scope_of};
use crate::git::{GitError, GitRepo};
use crate::record::{Id, Parsed, parse_record};
use crate::tree::{Mode, Oid, Tree, TreeError};

/// Where the manifest's identity lives: one per repository, in the root folder, the one path whose versions a report
/// reads (T12). The evaluator never reads it: it is outside `records/` (`SEMANTICS.md` §Folders and record files).
pub const MANIFEST_PATH: &str = ".knowledge/sync.json";
/// Where the manifest's records list lives, beside its identity, in a file of its own (D17): a report reads every past
/// version of the identity and never one of this file, so a version stays a few hundred bytes however many records the
/// copy holds. It carries its write's id, so the two files read as one write or not at all. Outside `records/` too.
pub const RECORDS_PATH: &str = ".knowledge/sync-records.json";
/// The manifest's schema, its `knowledge_sync` key.
pub const MANIFEST_SCHEMA: u64 = 1;
/// The most manifest versions a report lists, newest first: a sync pull request merged every day for eleven years.
/// Past it the report says so (`versions_cut`), and the server decides.
pub const VERSIONS_MAX: usize = 4_096;
/// Blobs read at once, manifest versions and record files alike, so a report holds at most this many at a time. The
/// bound is a count, not bytes: a tree entry carries no size, so each blob is kept to `ANCHORED_READ_MAX + 1` bytes
/// (64 MiB + 1), not `RECORD_FILE_MAX` (64 KiB), whatever the file should be. Files the job wrote are far smaller: a
/// version is the identity file alone, a few hundred bytes (D17), and a record file is at most 64 KiB.
const READ_BATCH: usize = 1_024;

/// The decision log's row a render was made at: the row's id (positive) and its chained hash (64 lower-case hex).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Watermark {
    #[serde(deserialize_with = "positive_row")]
    pub row: i64,
    #[serde(deserialize_with = "sha256_hex")]
    pub chain: String,
}

/// One record file of the copy, as the job wrote it: the record's id, the file's path from the repository's root and
/// the sha256 of its bytes (64 lower-case hex).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestRecord {
    #[serde(deserialize_with = "record_id")]
    pub id: String,
    pub path: String,
    #[serde(deserialize_with = "sha256_hex")]
    pub sha256: String,
}

/// The manifest the job writes with the copy, one write in two files (D17): its identity (`MANIFEST_PATH`), the
/// watermark and the write id, and its records list (`RECORDS_PATH`). The records serve the offline drift `docbrain
/// status` shows, and are never sent to the server (T13).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub knowledge_sync: u64,
    pub watermark: Watermark,
    pub write_id: String,
    pub records: Vec<ManifestRecord>,
}

/// The identity file as `render` writes it and `parse` takes it back: these three keys and no other.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct IdentityFile {
    knowledge_sync: u64,
    watermark: Watermark,
    #[serde(deserialize_with = "write_id_hex")]
    write_id: String,
}

/// The records file as `render` writes it and `parse` takes it back: the schema, the id of the write it belongs to,
/// and the records, and no other key.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordsFile {
    knowledge_sync: u64,
    #[serde(deserialize_with = "write_id_hex")]
    write_id: String,
    records: Vec<ManifestRecord>,
}

/// `value` as JSON, two spaces to a level, one newline at the end.
fn pretty(value: &impl Serialize) -> String {
    // Plain strings and integers in a fixed shape: serialising them cannot fail.
    let mut text = serde_json::to_string_pretty(value).unwrap_or_default();
    text.push('\n');
    text
}

impl Manifest {
    /// The two files of one write, each with its path: a pure function of the fields, with no time and no counter
    /// (N14). Keys in a fixed order, records in byte order of path, two spaces to a level, one newline at the end. The
    /// job writes both in one commit: each names the write id, so one without the other reads as no manifest (`parse`).
    pub fn render(&self) -> [(&'static str, String); 2] {
        let mut records = self.records.clone();
        records.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.id.cmp(&b.id)));
        let identity = IdentityFile { knowledge_sync: self.knowledge_sync, watermark: self.watermark.clone(), write_id: self.write_id.clone() };
        let records = RecordsFile { knowledge_sync: self.knowledge_sync, write_id: self.write_id.clone(), records };
        [(MANIFEST_PATH, pretty(&identity)), (RECORDS_PATH, pretty(&records))]
    }

    /// The manifest a tree holds, from its two files' blobs (never a working tree), else `None`: either file
    /// missing or not a regular file, or the two not one write (`parse`).
    pub fn read(tree: &dyn Tree) -> Result<Option<Manifest>, TreeError> {
        let mut oids = Vec::with_capacity(2);
        for path in [MANIFEST_PATH, RECORDS_PATH] {
            match tree.entry(path)? {
                Some(e) if matches!(e.mode, Mode::File | Mode::Executable) => oids.push(e.oid),
                _ => return Ok(None),
            }
        }
        Ok(match tree.read_many(&oids)?.as_slice() {
            [identity, records] => Manifest::parse(identity, records),
            _ => None,
        })
    }

    /// The manifest of one write from its identity file and its records file, else `None`. Each holds the keys
    /// `render` writes and no other, each well formed: schema 1 in both, one write id in both, and records each with an
    /// id the record grammar takes, a path to a `.md` file in a folder's records, and a sha256. Key order, spacing and
    /// the records' order are not checked.
    pub fn parse(identity: &[u8], records: &[u8]) -> Option<Manifest> {
        let i: IdentityFile = serde_json::from_slice(identity).ok()?;
        let r: RecordsFile = serde_json::from_slice(records).ok()?;
        let one_write = i.knowledge_sync == MANIFEST_SCHEMA && r.knowledge_sync == MANIFEST_SCHEMA && r.write_id == i.write_id;
        (one_write && r.records.iter().all(|x| path_ok(&x.path)))
            .then_some(Manifest { knowledge_sync: i.knowledge_sync, watermark: i.watermark, write_id: i.write_id, records: r.records })
    }
}

/// `s` is `len` lower-case hex characters.
fn lower_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A path to a `.md` file in a folder's records, from the repository's root, with no empty, `.` or `..` part.
fn path_ok(p: &str) -> bool {
    p.ends_with(".md")
        && !p.contains('\\')
        && p.split('/').all(|seg| !seg.is_empty() && seg != "." && seg != "..")
        && scope_of(p).is_some()
}

/// Read back, a field takes only text of its own shape, and any other refuses the whole value: so no file's words
/// travel in a report, a version or a manifest, whoever wrote it (N13, R522-79; the server's side). Each shape is
/// checked here, once. The refusal names the shape, never the text.
fn shaped<'de, D: Deserializer<'de>>(d: D, ok: fn(&str) -> bool, what: &'static str) -> Result<String, D::Error> {
    let s = String::deserialize(d)?;
    if ok(&s) { Ok(s) } else { Err(serde::de::Error::custom(what)) }
}

fn sha256_hex<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    shaped(d, |s| lower_hex(s, 64), "not a sha256 in lower-case hex")
}

fn write_id_hex<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    shaped(d, |s| lower_hex(s, 32), "not a write id: 32 lower-case hex")
}

fn record_id<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    shaped(d, |s| Id::parse(s).is_some_and(|i| !i.is_example()), "not a record id")
}

fn commit_id<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    shaped(d, |s| lower_hex(s, 40) || lower_hex(s, 64), "not a commit id: 40 or 64 lower-case hex")
}

fn positive_row<'de, D: Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    let row = i64::deserialize(d)?;
    if row > 0 { Ok(row) } else { Err(serde::de::Error::custom("not a log row: a positive integer")) }
}

/// What a report says of one manifest version: its identity, or that an edit left none that can be read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "as", rename_all = "snake_case")]
pub enum Version {
    Read {
        watermark: Watermark,
        #[serde(deserialize_with = "write_id_hex")]
        write_id: String,
    },
    Unreadable {
        #[serde(deserialize_with = "sha256_hex")]
        sha256: String,
    },
}

/// The three keys a version is known by; every other key is left unread.
#[derive(Deserialize)]
struct Identity {
    knowledge_sync: u64,
    watermark: Watermark,
    #[serde(deserialize_with = "write_id_hex")]
    write_id: String,
}

impl Version {
    /// A manifest version from its identity file's bytes, read from its identity keys alone: an edit that adds any
    /// other key leaves the version as it was (N13), and an edit that leaves no identity to read is `Unreadable`, named
    /// by the bytes' sha256, which the server holds as a version its log lacks (R10).
    pub fn of(bytes: &[u8]) -> Version {
        match serde_json::from_slice::<Identity>(bytes) {
            Ok(i) if i.knowledge_sync == MANIFEST_SCHEMA => Version::Read { watermark: i.watermark, write_id: i.write_id },
            _ => Version::Unreadable { sha256: Oid::sha256_of(bytes).to_string() },
        }
    }
}

/// A fresh write id for one write of the manifest: 128 bits from the operating system's secure random source, as 32
/// lower-case hex. Never derived from content or a counter, so no restore of the server resets it (T12, decision 164).
pub fn mint_write_id() -> Result<String, getrandom::Error> {
    let mut buf = [0u8; 16];
    getrandom::fill(&mut buf)?;
    Ok(hex::encode(buf))
}

/// One record file of a branch: its record's id and the sha256 of its blob's bytes (64 lower-case hex).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordHash {
    #[serde(deserialize_with = "record_id")]
    pub id: String,
    #[serde(deserialize_with = "sha256_hex")]
    pub sha256: String,
}

/// What the job reports of one branch, read only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchReport {
    /// The commit read.
    #[serde(deserialize_with = "commit_id")]
    pub commit: String,
    /// Every version of the manifest in the commit's history, newest first; the first is the watermark.
    pub versions: Vec<Version>,
    /// The history held more than `VERSIONS_MAX` versions: only the newest are listed.
    pub versions_cut: bool,
    /// Each record file at the commit, under each id it is held for (`ids_of`), in order of id, then hash.
    pub records: Vec<RecordHash>,
}

/// Why a branch could not be reported.
#[derive(Debug, thiserror::Error)]
pub enum ReportError {
    #[error("the checkout is shallow: the job needs the default branch's whole history")]
    Shallow,
    #[error("more than {} record files", RECORDS_PER_PASS)]
    TooManyRecords,
    #[error(transparent)]
    Git(#[from] GitError),
    #[error(transparent)]
    Tree(#[from] TreeError),
}

/// What the job reports of the branch at `tip`, read only: every manifest version in its history, not only the one at
/// `tip`, and each record file at `tip` as its id and the hash of its blob there, never of the working tree. Refused on
/// a shallow clone, whose history would hide versions, and past `RECORDS_PER_PASS` record files, since a cut list would
/// read as deletions.
pub fn read_branch(repo: &GitRepo, tip: &Oid) -> Result<BranchReport, ReportError> {
    read_branch_bounded(repo, tip, VERSIONS_MAX)
}

/// `read_branch` with the bound on versions given: past `versions_max` the newest are listed and the report says it is
/// cut (D6). The job reads with `VERSIONS_MAX`; a test reaches the bound with a few versions.
pub fn read_branch_bounded(repo: &GitRepo, tip: &Oid, versions_max: usize) -> Result<BranchReport, ReportError> {
    if repo.is_shallow()? {
        return Err(ReportError::Shallow);
    }
    // History first: it reads trees only, so a clone that holds none fails here, before every tree of the commit is
    // listed.
    let (blobs, versions_cut) = repo.path_versions(tip, MANIFEST_PATH, versions_max)?;
    let tree = repo.commit_tree(tip)?;
    let files: Vec<(String, Oid)> = tree
        .list("")?
        .into_iter()
        .filter(|(p, e)| scope_of(p).is_some() && is_record(p, e) && e.mode != Mode::Symlink)
        .map(|(p, e)| (p, e.oid))
        .collect();
    if files.len() > RECORDS_PER_PASS {
        return Err(ReportError::TooManyRecords);
    }

    tree.prefetch(&blobs);
    let mut versions = Vec::with_capacity(blobs.len());
    for batch in blobs.chunks(READ_BATCH) {
        versions.extend(tree.read_many(batch)?.iter().map(|b| Version::of(b)));
    }

    let listed = listed_ids(&tree)?;
    let oids: Vec<Oid> = files.iter().map(|(_, o)| o.clone()).collect();
    tree.prefetch(&oids);
    let mut records = Vec::new();
    for (paths, oids) in files.chunks(READ_BATCH).zip(oids.chunks(READ_BATCH)) {
        for ((path, _), bytes) in paths.iter().zip(tree.read_many(oids)?) {
            let Some(scope) = scope_of(path) else { continue };
            let sha256 = Oid::sha256_of(&bytes).to_string();
            for id in ids_of(scope, path, &bytes, &listed) {
                records.push(RecordHash { id: id.as_str().to_owned(), sha256: sha256.clone() });
            }
        }
    }
    records.sort_by(|a, b| a.id.cmp(&b.id).then_with(|| a.sha256.cmp(&b.sha256)));
    Ok(BranchReport { commit: tip.to_string(), versions, versions_cut, records })
}

/// The ids a record file at `path` is reported under, so a file an edit left invalid still reads as held at the head,
/// never as deleted (E3, the model's `Obs`). An id is the front matter's, never the file name's (`SEMANTICS.md`
/// §Identity and supersession): the record's, as the evaluator reads it; else each id the front matter names under its
/// `id` key, read from that key alone whatever else in the file is invalid (as D4 reads a manifest's identity); else
/// the id the tip's records file lists for that path, the file DocBrain wrote there (D3, D17). A file none of these
/// names an id for is not reported: no item can be named for it.
fn ids_of(scope: &str, path: &str, bytes: &[u8], listed: &HashMap<String, Id>) -> Vec<Id> {
    match parse_record(scope, bytes) {
        Parsed::Valid(r) => return vec![r.id],
        Parsed::Newer { id: Some(id), .. } => return vec![id],
        Parsed::Newer { id: None, .. } | Parsed::Invalid { .. } => {}
    }
    let named = ids_named(bytes);
    if !named.is_empty() {
        return named;
    }
    listed.get(path).copied().into_iter().collect()
}

/// Each distinct id a record file's front matter names under a top-level `id` key: the lines between the first two
/// `---` lines of its first `RECORD_FILE_MAX` bytes, the value single-quoted, double-quoted or plain, a comment after it
/// left out. Conflict markers can leave two; the file then holds both records' words, so both are named.
fn ids_named(bytes: &[u8]) -> Vec<Id> {
    let head = bytes.get(..usize::try_from(RECORD_FILE_MAX).unwrap_or(usize::MAX)).unwrap_or(bytes);
    let lossy = String::from_utf8_lossy(head);
    let whole: &str = &lossy;
    let text = whole.strip_prefix('\u{FEFF}').unwrap_or(whole);
    let mut lines = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l));
    if lines.next() != Some("---") {
        return Vec::new();
    }
    let mut ids: Vec<Id> = Vec::new();
    for line in lines {
        if line == "---" {
            return ids;
        }
        let Some(value) = line.strip_prefix("id:") else { continue };
        let value = value.split('#').next().unwrap_or_default().trim();
        let value = value
            .strip_prefix('\'')
            .and_then(|v| v.strip_suffix('\''))
            .or_else(|| value.strip_prefix('"').and_then(|v| v.strip_suffix('"')))
            .unwrap_or(value);
        let id = Id::parse(value).filter(|i| !i.is_example() && !ids.contains(i));
        ids.extend(id);
    }
    // No closing line: no front matter.
    Vec::new()
}

/// The ids the tip's records file lists by path: the record files DocBrain wrote there (D3, D17). Read from each
/// entry's `id` and `path` alone, each id the record grammar takes, whatever else the file or the identity beside it
/// holds; a records file missing, a link, or with no such list names none.
fn listed_ids(tree: &impl Tree) -> Result<HashMap<String, Id>, TreeError> {
    #[derive(Deserialize)]
    struct Listing {
        records: Vec<Listed>,
    }
    #[derive(Deserialize)]
    struct Listed {
        id: String,
        path: String,
    }
    let Some(e) = tree.entry(RECORDS_PATH)? else { return Ok(HashMap::new()) };
    if !matches!(e.mode, Mode::File | Mode::Executable) {
        return Ok(HashMap::new());
    }
    let blobs = tree.read_many(std::slice::from_ref(&e.oid))?;
    let Some(Ok(listing)) = blobs.first().map(|b| serde_json::from_slice::<Listing>(b)) else { return Ok(HashMap::new()) };
    Ok(listing.records.into_iter().filter_map(|r| Some((r.path, Id::parse(&r.id).filter(|i| !i.is_example())?))).collect())
}
