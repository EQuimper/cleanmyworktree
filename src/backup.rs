//! `cmw rm --backup`: save local-only work before a worktree is removed.
//!
//! Kept: staged and unstaged patches, untracked files, ignored files that cannot be regenerated
//! (secrets, local config, unknown local data) and a bundle of commits no branch contains.
//! Dropped: dependencies and build outputs (what `rules` classifies as clone, regen or skip),
//! except agent config. Backups older than `CMW_BACKUP_DAYS` (default 7) are pruned afterwards.

use crate::output::{CmwError, Ctx, Result, human_bytes};
use crate::rules::{Rule, RuleSet, Strategy};
use crate::{clone, config, git, paths};
use serde::Serialize;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const DEFAULT_DAYS: u64 = 7;
const BIG_BYTES: u64 = 1 << 30;
const MAX_DEPTH: usize = 12;

#[derive(Debug, Clone, Serialize)]
pub struct Dropped {
    pub path: String,
    pub pattern: String,
    pub strategy: Strategy,
    pub ecosystem: String,
}

#[derive(Debug, Serialize)]
pub struct BackupReport {
    pub path: PathBuf,
    pub files: u64,
    pub bytes: u64,
    pub dropped: Vec<Dropped>,
    pub staged_patch: bool,
    pub unstaged_patch: bool,
    pub head_bundle: bool,
}

impl BackupReport {
    pub fn human(&self, dry_run: bool) -> String {
        let verb = if dry_run { "would back up" } else { "backup:" };
        let mut s = format!(
            "{verb} {} ({} files, {}",
            paths::tilde(&self.path),
            self.files,
            human_bytes(self.bytes)
        );
        let mut names: Vec<&str> = Vec::new();
        for d in &self.dropped {
            if !names.contains(&d.path.as_str()) {
                names.push(&d.path);
            }
        }
        if !names.is_empty() {
            let shown: Vec<&str> = names.iter().take(5).copied().collect();
            s.push_str(&format!("; skipped {}", shown.join(", ")));
            if names.len() > 5 {
                s.push_str(&format!(" +{} more", names.len() - 5));
            }
        }
        s.push(')');
        s
    }
}

struct Item {
    rel: String,
    kind: &'static str,
    bytes: u64,
    files: u64,
}

struct Plan {
    items: Vec<Item>,
    dropped: Vec<Dropped>,
    staged: Vec<u8>,
    unstaged: Vec<u8>,
    needs_bundle: bool,
    head: String,
    delete_branch: Option<String>,
}

enum Verdict<'a> {
    Keep,
    /// Generated native project: keep only its secrets and config files.
    Native,
    Drop(&'a Rule),
}

fn verdict<'a>(rules: &'a RuleSet, root: &Path, rel: &str, is_dir: bool) -> Verdict<'a> {
    match rules.classify_at(root, rel, is_dir) {
        None => Verdict::Keep,
        Some(r) if r.native_project && is_dir => Verdict::Native,
        Some(r) => match r.strategy {
            Strategy::Copy => Verdict::Keep,
            Strategy::Clone if r.ecosystem == "agent" => Verdict::Keep,
            _ => Verdict::Drop(r),
        },
    }
}

fn dropped(rel: &str, r: &Rule) -> Dropped {
    Dropped {
        path: rel.trim_end_matches('/').to_string(),
        pattern: r.pattern.clone(),
        strategy: r.strategy,
        ecosystem: r.ecosystem.clone(),
    }
}

/// Entries of a kept directory, minus nested dropped directories. `only_copy`: keep nested files
/// only when a copy rule matches (generated native projects). Returns true when nothing below was
/// dropped, so the caller can keep the directory whole.
fn scan(
    rules: &RuleSet,
    root: &Path,
    rel: &str,
    only_copy: bool,
    depth: usize,
    out: &mut Vec<String>,
    drops: &mut Vec<Dropped>,
) -> Result<bool> {
    let io = |what: &str, e: std::io::Error| {
        CmwError::error(format!("could not read {what} for backup: {e}"))
    };
    let dir = root.join(rel);
    let mut entries = Vec::new();
    for e in std::fs::read_dir(&dir).map_err(|e| io(&dir.display().to_string(), e))? {
        entries.push(e.map_err(|e| io(&dir.display().to_string(), e))?);
    }
    entries.sort_by_key(|e| e.file_name());
    let mut clean = true;
    let mut kept: Vec<String> = Vec::new();
    for e in entries {
        let child_path = e.path();
        let ft = e
            .file_type()
            .map_err(|e| io(&child_path.display().to_string(), e))?;
        let child = format!("{rel}/{}", e.file_name().to_string_lossy());
        if ft.is_dir() {
            match verdict(rules, root, &child, true) {
                Verdict::Drop(r) => {
                    drops.push(dropped(&child, r));
                    clean = false;
                }
                v => {
                    let native = matches!(v, Verdict::Native);
                    if depth >= MAX_DEPTH && !only_copy && !native {
                        kept.push(child);
                        continue;
                    }
                    let mut sub = Vec::new();
                    let whole = scan(
                        rules,
                        root,
                        &child,
                        only_copy || native,
                        depth + 1,
                        &mut sub,
                        drops,
                    )?;
                    if whole && !only_copy && !native {
                        kept.push(child);
                    } else {
                        clean = false;
                        kept.extend(sub);
                    }
                }
            }
        } else if only_copy {
            if rules
                .classify_at(root, &child, false)
                .is_some_and(|r| r.strategy == Strategy::Copy)
            {
                kept.push(child);
            } else {
                clean = false;
            }
        } else if let Verdict::Drop(r) = verdict(rules, root, &child, false) {
            // Report it: a file left out of the backup must show up in `dropped`.
            drops.push(dropped(&child, r));
            clean = false;
        } else {
            kept.push(child);
        }
    }
    out.extend(kept);
    Ok(clean)
}

/// Apparent bytes and file count under `p`; symlinks are counted, never followed.
fn measure(p: &Path) -> (u64, u64) {
    let Ok(m) = std::fs::symlink_metadata(p) else {
        return (0, 0);
    };
    if !m.is_dir() {
        return (m.len(), 1);
    }
    let Ok(rd) = std::fs::read_dir(p) else {
        return (0, 0);
    };
    rd.flatten().fold((0, 0), |(b, f), e| {
        let (eb, ef) = measure(&e.path());
        (b + eb, f + ef)
    })
}

fn item(root: &Path, rel: &str, kind: &'static str) -> Item {
    let rel = rel.trim_end_matches('/').to_string();
    let (bytes, files) = measure(&root.join(&rel));
    Item {
        rel,
        kind,
        bytes,
        files,
    }
}

fn plan(wt: &Path, delete_branch: Option<&str>) -> Result<Plan> {
    preflight(wt)?;
    let (rules, _) = config::ruleset(wt)?;
    let mut items: Vec<Item> = Vec::new();
    let mut drops: Vec<Dropped> = Vec::new();

    // Strict: a warning ("could not open directory") means the listing is incomplete.
    let raw = git::run_raw_strict(wt, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    for rel in String::from_utf8_lossy(&raw)
        .split('\0')
        .filter(|s| !s.is_empty())
    {
        items.push(item(wt, rel, "untracked"));
    }

    let ignored = git::run_raw_strict(
        wt,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "-z",
        ],
    )?;
    for entry in String::from_utf8_lossy(&ignored)
        .split('\0')
        .filter(|s| !s.is_empty())
    {
        let is_dir = entry.ends_with('/');
        let rel = entry.trim_end_matches('/');
        if rel.split('/').any(|c| c == "..") {
            continue;
        }
        match verdict(&rules, wt, rel, is_dir) {
            Verdict::Drop(r) => drops.push(dropped(rel, r)),
            Verdict::Keep if !is_dir => items.push(item(wt, rel, "ignored")),
            v => {
                let native = matches!(v, Verdict::Native);
                let mut sub = Vec::new();
                let whole = scan(&rules, wt, rel, native, 0, &mut sub, &mut drops)?;
                if whole && !native {
                    items.push(item(wt, rel, "ignored"));
                } else {
                    items.extend(sub.iter().map(|s| item(wt, s, "ignored")));
                }
            }
        }
    }
    // Tracked files hidden from `git diff` (assume-unchanged, skip-worktree): copy them raw.
    let listing = git::run_raw_strict(wt, &["ls-files", "-v", "-z"])?;
    for rec in listing.split(|b| *b == 0).filter(|r| r.len() > 2) {
        let tag = rec[0];
        if !(tag.is_ascii_lowercase() || tag == b'S') {
            continue;
        }
        let rel = String::from_utf8_lossy(&rec[2..]).into_owned();
        match std::fs::symlink_metadata(wt.join(&rel)) {
            Ok(m) if !m.is_dir() => items.push(item(wt, &rel, "flagged")),
            Ok(_) => {}
            // Sparse checkout (skip-worktree, `S` or `s`): absence is expected.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && matches!(tag, b'S' | b's') => {}
            // Assume-unchanged hides a deletion from `git diff`; the patches would not record it.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(CmwError::refused(
                    format!(
                        "{rel} is marked assume-unchanged and missing on disk; a backup cannot record its deletion"
                    ),
                    format!(
                        "git -C {} update-index --no-assume-unchanged {}",
                        crate::output::sh_quote(&wt.display().to_string()),
                        crate::output::sh_quote(&rel)
                    ),
                ));
            }
            Err(e) => {
                return Err(CmwError::error(format!(
                    "could not read {rel} for backup: {e}"
                )));
            }
        }
    }
    items.sort_by(|a, b| a.rel.cmp(&b.rel));
    drops.sort_by(|a, b| a.path.cmp(&b.path));

    let diff = |staged: bool| {
        let mut args = vec![
            "diff",
            "--no-textconv",
            "--no-ext-diff",
            "--no-color",
            "-U3",
            "--binary",
            "--src-prefix=a/",
            "--dst-prefix=b/",
        ];
        if staged {
            args.push("--cached");
        }
        git::run_raw(wt, &args)
    };
    let head = git::run(wt, &["rev-parse", "HEAD"])?;
    // Only refs that survive `rm` count: the branch it deletes does not protect HEAD.
    let holders = git::run_raw(
        wt,
        &[
            "for-each-ref",
            "--contains",
            "HEAD",
            "--format=%(refname)",
            "refs/heads",
            "refs/remotes",
        ],
    )?;
    let doomed = delete_branch.map(|b| format!("refs/heads/{b}"));
    let needs_bundle = !String::from_utf8_lossy(&holders)
        .lines()
        .map(str::trim)
        .any(|r| !r.is_empty() && Some(r) != doomed.as_deref());
    Ok(Plan {
        items,
        dropped: drops,
        staged: diff(true)?,
        unstaged: diff(false)?,
        needs_bundle,
        head,
        delete_branch: delete_branch.map(str::to_string),
    })
}

/// Refuse states a backup cannot capture faithfully, even with `--force`.
fn preflight(wt: &Path) -> Result<()> {
    let p = wt.display().to_string();
    if !git::run_raw(wt, &["ls-files", "-u", "-z"])?.is_empty() {
        return Err(CmwError::refused(
            format!("{p} has unmerged index entries; a backup cannot capture a conflict"),
            "resolve the conflicts, or run `git merge --abort`",
        ));
    }
    let hint = "save the nested repo yourself, then run `cmw rm <name> --force` without --backup";
    let index = git::gitlinks(wt, false)?;
    // A staged `git rm --cached <submodule>` leaves the gitlink only in HEAD.
    let head = git::gitlinks(wt, true)?;
    if index != head {
        return Err(CmwError::refused(
            format!("{p} has a staged submodule change; a backup cannot capture it"),
            hint,
        ));
    }
    // An uninitialized gitlink (empty or missing directory) holds no local work: the commit it
    // points to is recorded in HEAD, which the backup already covers.
    for (rel, _) in &index {
        if git::gitlink_populated(wt, rel)? {
            return Err(CmwError::refused(
                format!(
                    "{p} has a submodule or nested repository at {}; a backup cannot capture it",
                    String::from_utf8_lossy(rel)
                ),
                hint,
            ));
        }
    }
    // A deinitialized submodule keeps its repository (and unpushed commits) in the git dir,
    // which the removal deletes.
    if git::has_submodule_repos(wt)? {
        return Err(CmwError::refused(
            format!(
                "{p} keeps submodule repositories in its git dir; a backup cannot capture them"
            ),
            hint,
        ));
    }
    Ok(())
}

fn canon(p: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(p).ok()
}

/// The directory must really be the worktree git thinks it is, of this repo.
pub fn verify_identity(wt: &Path, common: &Path) -> Result<()> {
    let hint = format!("git worktree repair {}", wt.display());
    let bad = |what: &str| {
        CmwError::refused(
            format!("{}: {what}; cmw cannot back it up", wt.display()),
            hint.clone(),
        )
    };
    let top = git::run(wt, &["rev-parse", "--show-toplevel"])
        .map_err(|_| bad("git does not recognise it as a worktree"))?;
    if canon(Path::new(&top)).is_none() || canon(Path::new(&top)) != canon(wt) {
        return Err(bad("git reports a different top level"));
    }
    let cd = git::common_dir(wt).map_err(|_| bad("git cannot find its repository"))?;
    if canon(&cd).is_none() || canon(&cd) != canon(common) {
        return Err(bad("it belongs to a different repository"));
    }
    // The admin dir its `.git` file names must point back at this very directory.
    let admin = git::run(wt, &["rev-parse", "--absolute-git-dir"])
        .map_err(|_| bad("git cannot find its admin directory"))?;
    let target = canon(wt).map(|w| w.join(".git"));
    let back = std::fs::read_to_string(Path::new(&admin).join("gitdir")).ok();
    let points_back = back.is_some_and(|t| {
        // `git worktree add --relative-paths` stores it relative to the admin dir.
        let g = Path::new(&admin).join(t.trim());
        target.is_some() && (Some(&g) == target.as_ref() || canon(&g) == target)
    });
    if !points_back {
        return Err(bad("its git admin directory belongs to another worktree"));
    }
    Ok(())
}

/// Absolute, symlink-free form of `root` even when it does not exist yet: the deepest existing
/// ancestor is canonicalized and the rest re-appended.
pub fn resolve_root(root: &Path) -> PathBuf {
    let abs = if root.is_absolute() {
        root.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|c| c.join(root))
            .unwrap_or_else(|_| root.to_path_buf())
    };
    let comps: Vec<_> = abs.components().collect();
    let mut resolved = PathBuf::new();
    let mut n = comps.len();
    while n > 0 {
        let prefix: PathBuf = comps[..n].iter().collect();
        if let Some(c) = canon(&prefix) {
            resolved = c;
            break;
        }
        n -= 1;
    }
    for c in &comps[n..] {
        match c {
            std::path::Component::ParentDir => {
                resolved.pop();
            }
            std::path::Component::CurDir => {}
            c => resolved.push(c),
        }
    }
    resolved
}

// ---------------------------------------------------------------------------------------------
// Time
// ---------------------------------------------------------------------------------------------

/// (year, month, day) of a day count since 1970-01-01 (proleptic Gregorian).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

/// (`YYYYMMDDTHHMMSSZ`, `YYYY-MM-DDTHH:MM:SSZ`) for a Unix timestamp.
fn utc_stamps(unix: i64) -> (String, String) {
    let (y, mo, d) = civil_from_days(unix.div_euclid(86_400));
    let t = unix.rem_euclid(86_400);
    let (h, mi, s) = (t / 3600, t % 3600 / 60, t % 60);
    (
        format!("{y:04}{mo:02}{d:02}T{h:02}{mi:02}{s:02}Z"),
        format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z"),
    )
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------------------------
// Writing
// ---------------------------------------------------------------------------------------------

fn mkdir_private(p: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(p)
}

/// Create a fresh `<repo_dir>/<stamp>-<name>[-N]` (0700) and return it.
fn create_unique(repo_dir: &Path, base: &str) -> Result<PathBuf> {
    mkdir_private(repo_dir)
        .map_err(|e| CmwError::error(format!("could not create {}: {e}", repo_dir.display())))?;
    for n in 1.. {
        let name = if n == 1 {
            base.to_string()
        } else {
            format!("{base}-{n}")
        };
        let dir = repo_dir.join(name);
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => {
                return Err(CmwError::error(format!(
                    "could not create {}: {e}",
                    dir.display()
                )));
            }
        }
    }
    unreachable!()
}

/// What `rm` deletes that `dir` lives in: the worktree, its git admin dir or one of its
/// DerivedData folders. Compared canonically, so symlinks cannot hide it.
fn doomed_by_removal(wt: &Path, dir: &Path, derived_data: &[PathBuf]) -> Option<String> {
    let dir = canon(dir).unwrap_or_else(|| resolve_root(dir));
    let admin = git::run(wt, &["rev-parse", "--absolute-git-dir"]).ok();
    let mut doomed: Vec<(String, PathBuf)> = vec![("the worktree".into(), wt.to_path_buf())];
    if let Some(a) = admin {
        doomed.push(("the worktree's git directory".into(), PathBuf::from(a)));
    }
    for d in derived_data {
        doomed.push(("a DerivedData folder of the worktree".into(), d.clone()));
    }
    doomed.into_iter().find_map(|(what, p)| {
        let p = canon(&p).unwrap_or(p);
        dir.starts_with(&p).then_some(what)
    })
}

fn next_free(repo_dir: &Path, base: &str) -> PathBuf {
    let mut dir = repo_dir.join(base);
    let mut n = 2;
    while dir.exists() {
        dir = repo_dir.join(format!("{base}-{n}"));
        n += 1;
    }
    dir
}

const BUNDLE_REF: &str = "HEAD";

/// Bundle the commits only HEAD holds. Any failure is an error: the worktree is about to go.
fn write_bundle(wt: &Path, dir: &Path, plan: &Plan) -> Result<()> {
    let bundle = dir.join("head.bundle");
    let file = bundle.to_string_lossy().into_owned();
    let exclude = plan
        .delete_branch
        .as_ref()
        .map(|b| format!("--exclude={b}"));
    let mut args: Vec<&str> = vec!["bundle", "create", &file, BUNDLE_REF, "--not"];
    if let Some(e) = &exclude {
        args.push(e);
    }
    args.extend(["--branches", "--remotes"]);
    git::run(wt, &args)
        .map_err(|e| CmwError::error(format!("could not bundle HEAD: {}", e.message)))?;
    if !bundle.is_file() {
        return Err(CmwError::error(
            "could not bundle HEAD: no bundle was written",
        ));
    }
    git::run(wt, &["bundle", "verify", &file])
        .map_err(|e| CmwError::error(format!("bundle failed verification: {}", e.message)))?;
    let heads = git::run(wt, &["bundle", "list-heads", &file])?;
    let ok = heads.lines().any(|l| {
        let mut it = l.split_whitespace();
        it.next() == Some(plan.head.as_str()) && it.next() == Some(BUNDLE_REF)
    });
    if !ok {
        return Err(CmwError::error(format!(
            "bundle does not contain {BUNDLE_REF} at {}",
            plan.head
        )));
    }
    Ok(())
}

fn write_all(
    wt: &Path,
    dir: &Path,
    plan: &Plan,
    meta: &Meta,
    created: (i64, &str),
    report: &mut BackupReport,
) -> Result<()> {
    let w = |name: &str, bytes: &[u8]| -> Result<()> {
        std::fs::write(dir.join(name), bytes)
            .map_err(|e| CmwError::error(format!("could not write {name}: {e}")))
    };
    if !plan.staged.is_empty() {
        w("staged.patch", &plan.staged)?;
    }
    if !plan.unstaged.is_empty() {
        w("unstaged.patch", &plan.unstaged)?;
    }
    let files = dir.join("files");
    mkdir_private(&files)?;
    for i in &plan.items {
        let dst = files.join(&i.rel);
        if std::fs::symlink_metadata(&dst).is_ok() {
            continue;
        }
        clone::clone_tree(&wt.join(&i.rel), &dst)?;
    }
    if plan.needs_bundle {
        write_bundle(wt, dir, plan)?;
        report.head_bundle = true;
    }
    let manifest = serde_json::json!({
        "tool": "cmw",
        "version": 1,
        "cmw_version": env!("CARGO_PKG_VERSION"),
        "created_at": created.1,
        "created_unix": created.0,
        "repo": meta.repo,
        "source_path": wt,
        "branch": meta.branch,
        "head": plan.head,
        "staged_patch": report.staged_patch,
        "unstaged_patch": report.unstaged_patch,
        "head_bundle": report.head_bundle,
        "files": plan.items.iter().map(|i| serde_json::json!({
            "path": i.rel, "kind": i.kind, "bytes": i.bytes,
        })).collect::<Vec<_>>(),
        "dropped": plan.dropped,
    });
    let text = serde_json::to_string_pretty(&manifest)
        .map_err(|e| CmwError::error(format!("manifest: {e}")))?;
    w("manifest.json", format!("{text}\n").as_bytes())?;

    let mut readme = format!(
        "cmw backup of {src}\n\
         Restore into a new worktree: set <repo> (any checkout of the repository) and <path>,\n\
         then run the lines below in a POSIX shell, in order.\n",
        src = wt.display()
    );
    readme.push_str(&format!(
        "  B={}; R=\"<repo>\"; W=\"<path>\"\n",
        crate::output::sh_quote(&dir.display().to_string())
    ));
    if report.head_bundle {
        readme.push_str(&format!(
            "  git -C \"$R\" fetch \"$B/head.bundle\" {BUNDLE_REF}   # commits no branch or remote had; fetched into the same repository, not a full history\n"
        ));
    }
    readme.push_str(&format!(
        "  git -C \"$R\" worktree add --detach \"$W\" {}\n  cd \"$W\"\n",
        plan.head
    ));
    if let Some(b) = &meta.branch {
        readme.push_str(&format!(
            "  # optional afterwards: git switch {b}   (only if that branch still exists)\n"
        ));
    }
    if report.staged_patch {
        readme.push_str("  git apply --index --whitespace=nowarn \"$B/staged.patch\"\n");
    }
    if report.unstaged_patch {
        readme.push_str("  git apply --whitespace=nowarn \"$B/unstaged.patch\"\n");
    }
    readme.push_str(
        "  cp -R \"$B/files/.\" .   # untracked and local-only files, secrets included\n",
    );
    w("README.txt", readme.as_bytes())
}

struct Meta {
    repo: String,
    branch: Option<String>,
}

/// Build the backup of `wt` under `<root>/<repo>/`. With `dry_run`, only compute the plan.
#[allow(clippy::too_many_arguments)]
pub fn run(
    ctx: &Ctx,
    wt: &Path,
    common: &Path,
    branch: Option<&str>,
    delete_branch: Option<&str>,
    root: &Path,
    derived_data: &[PathBuf],
    dry_run: bool,
) -> Result<BackupReport> {
    let root = &resolve_root(root);
    if canon(wt).is_some_and(|w| root.starts_with(&w)) {
        return Err(CmwError::refused(
            format!(
                "the backup directory {} is inside the worktree being removed",
                root.display()
            ),
            "set CMW_HOME to a directory outside the worktree",
        ));
    }
    let plan = plan(wt, delete_branch)?;
    let repo = git::repo_name(common);
    let unix = now_unix();
    let (compact, rfc) = utc_stamps(unix);
    let dirname = wt
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "worktree".into());
    let base = format!("{compact}-{dirname}");
    let repo_dir = root.join(&repo);

    let mut report = BackupReport {
        path: PathBuf::new(),
        files: plan.items.iter().map(|i| i.files).sum(),
        bytes: plan.items.iter().map(|i| i.bytes).sum(),
        dropped: plan.dropped.clone(),
        staged_patch: !plan.staged.is_empty(),
        unstaged_patch: !plan.unstaged.is_empty(),
        head_bundle: plan.needs_bundle,
    };
    if report.bytes > BIG_BYTES {
        let mut big: Vec<&Item> = plan.items.iter().collect();
        big.sort_by_key(|i| std::cmp::Reverse(i.bytes));
        let names: Vec<String> = big
            .iter()
            .take(3)
            .map(|i| format!("{} ({})", i.rel, human_bytes(i.bytes)))
            .collect();
        ctx.warn(format!(
            "backup is {}; largest: {}. Classify big regenerable dirs in .cmw.toml to skip them",
            human_bytes(report.bytes),
            names.join(", ")
        ));
    }
    if dry_run {
        report.path = next_free(&repo_dir, &base);
        if let Some(what) = doomed_by_removal(wt, &resolve_root(&report.path), derived_data) {
            return Err(CmwError::refused(
                format!(
                    "the backup directory {} is inside {what}, which the removal deletes",
                    report.path.display()
                ),
                "set CMW_HOME to a directory outside the worktree",
            ));
        }
        return Ok(report);
    }

    let dir = create_unique(&repo_dir, &base)?;
    if let Some(what) = doomed_by_removal(wt, &dir, derived_data) {
        // Empty dir we just made; removal must not be able to take the backup with it.
        let _ = std::fs::remove_dir(&dir);
        return Err(CmwError::refused(
            format!(
                "the backup directory {} is inside {what}, which the removal deletes",
                dir.display()
            ),
            "set CMW_HOME to a directory outside the worktree",
        ));
    }
    report.path = dir.clone();
    let meta = Meta {
        repo,
        branch: branch.map(str::to_string),
    };
    if let Err(e) = write_all(wt, &dir, &plan, &meta, (unix, &rfc), &mut report) {
        if clone::remove_any(&dir).is_err() {
            ctx.warn(format!("could not remove partial backup {}", dir.display()));
        }
        return Err(e);
    }
    Ok(report)
}

// ---------------------------------------------------------------------------------------------
// Retention
// ---------------------------------------------------------------------------------------------

/// `CMW_BACKUP_DAYS`: None disables pruning (0); invalid values warn and fall back to 7.
pub fn retention_days(ctx: &Ctx) -> Option<u64> {
    match std::env::var("CMW_BACKUP_DAYS") {
        Err(_) => Some(DEFAULT_DAYS),
        Ok(v) => match v.trim().parse::<u64>() {
            Ok(0) => None,
            Ok(n) => Some(n),
            Err(_) => {
                ctx.warn(format!(
                    "invalid CMW_BACKUP_DAYS={v:?}; using {DEFAULT_DAYS}"
                ));
                Some(DEFAULT_DAYS)
            }
        },
    }
}

fn created_unix(dir: &Path) -> Option<i64> {
    let manifest = dir.join("manifest.json");
    if !std::fs::symlink_metadata(&manifest)
        .ok()?
        .file_type()
        .is_file()
    {
        return None;
    }
    let text = std::fs::read_to_string(manifest).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    (v.get("tool")?.as_str()? == "cmw")
        .then(|| v.get("created_unix")?.as_i64())
        .flatten()
}

fn cutoff(now: i64, days: u64) -> i64 {
    let days = i64::try_from(days).unwrap_or(i64::MAX);
    now.saturating_sub(days.saturating_mul(86_400))
}

/// Delete cmw backups older than `days` under `<root>/<repo>/`, except `keep`. Only real
/// directories whose manifest is a regular file saying `"tool":"cmw"` are touched; symlinks are
/// never followed.
pub fn prune(ctx: &Ctx, root: &Path, days: u64, keep: &Path) -> Vec<PathBuf> {
    prune_at(ctx, root, days, keep, now_unix())
}

fn is_real_dir(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_dir())
}

fn prune_at(ctx: &Ctx, root: &Path, days: u64, keep: &Path, now: i64) -> Vec<PathBuf> {
    let cutoff = cutoff(now, days);
    let mut pruned = Vec::new();
    if !is_real_dir(root) {
        return pruned;
    }
    let keep = canon(keep).unwrap_or_else(|| keep.to_path_buf());
    let Ok(repos) = std::fs::read_dir(root) else {
        return pruned;
    };
    for repo in repos.flatten() {
        if !repo.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(repo.path()) else {
            continue;
        };
        for b in rd.flatten() {
            let p = b.path();
            if !b.file_type().is_ok_and(|t| t.is_dir()) || canon(&p).as_ref() == Some(&keep) {
                continue;
            }
            if created_unix(&p).is_some_and(|t| t < cutoff) {
                match clone::remove_any(&p) {
                    Ok(()) => pruned.push(p),
                    Err(e) => ctx.warn(format!("could not prune backup {}: {e}", p.display())),
                }
            }
        }
    }
    pruned.sort();
    pruned
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths_of(v: &[String]) -> Vec<&str> {
        v.iter().map(String::as_str).collect()
    }

    #[test]
    fn timestamps_are_utc() {
        assert_eq!(
            utc_stamps(0),
            ("19700101T000000Z".into(), "1970-01-01T00:00:00Z".into())
        );
        assert_eq!(utc_stamps(1_700_000_000).1, "2023-11-14T22:13:20Z");
        // Leap day and the day after.
        assert_eq!(utc_stamps(951_782_400).1, "2000-02-29T00:00:00Z");
        assert_eq!(utc_stamps(951_868_800).1, "2000-03-01T00:00:00Z");
        assert_eq!(utc_stamps(-1).1, "1969-12-31T23:59:59Z");
        assert_eq!(utc_stamps(4_102_444_799).0, "20991231T235959Z");
    }

    #[test]
    fn classifies_keep_and_drop() {
        let rules = RuleSet::builtin_only();
        let is = |rel: &str, dir: bool| match verdict(&rules, Path::new("."), rel, dir) {
            Verdict::Keep => "keep",
            Verdict::Native => "native",
            Verdict::Drop(_) => "drop",
        };
        assert_eq!(is(".env", false), "keep");
        assert_eq!(is("localdata", true), "keep");
        assert_eq!(is("node_modules", true), "drop");
        assert_eq!(is("build", true), "drop");
        assert_eq!(is(".venv", true), "drop");
        assert_eq!(is("debug.log", false), "drop");
        assert_eq!(is(".claude", true), "keep");
        assert_eq!(is(".agents", true), "keep");
        assert_eq!(is(".claude/worktrees", true), "drop");
        assert_eq!(is("ios", true), "native");
    }

    fn touch(p: &Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, "x").unwrap();
    }

    #[test]
    fn claude_dir_keeps_config_but_not_worktrees() {
        let tmp = tempfile::tempdir().unwrap();
        touch(&tmp.path().join(".claude/settings.local.json"));
        touch(&tmp.path().join(".claude/worktrees/w1/big.bin"));
        let rules = RuleSet::builtin_only();
        let (mut out, mut drops) = (Vec::new(), Vec::new());
        let whole = scan(
            &rules,
            tmp.path(),
            ".claude",
            false,
            0,
            &mut out,
            &mut drops,
        )
        .unwrap();
        assert!(!whole);
        assert_eq!(paths_of(&out), [".claude/settings.local.json"]);
        assert_eq!(drops[0].path, ".claude/worktrees");
    }

    #[test]
    fn expo_native_dir_keeps_secrets_only() {
        let tmp = tempfile::tempdir().unwrap();
        touch(&tmp.path().join("ios/GoogleService-Info.plist"));
        touch(&tmp.path().join("ios/Pods/Alamofire/a.swift"));
        touch(&tmp.path().join("ios/build/out.o"));
        touch(&tmp.path().join("ios/App/AppDelegate.swift"));
        touch(&tmp.path().join("android/app/google-services.json"));
        touch(&tmp.path().join("android/.gradle/cache.bin"));
        let rules = RuleSet::builtin_only();
        let (mut out, mut drops) = (Vec::new(), Vec::new());
        scan(&rules, tmp.path(), "ios", true, 0, &mut out, &mut drops).unwrap();
        scan(&rules, tmp.path(), "android", true, 0, &mut out, &mut drops).unwrap();
        assert_eq!(
            paths_of(&out),
            [
                "ios/GoogleService-Info.plist",
                "android/app/google-services.json"
            ]
        );
        let names: Vec<&str> = drops.iter().map(|d| d.path.as_str()).collect();
        assert_eq!(names, ["ios/Pods", "ios/build", "android/.gradle"]);
    }

    #[test]
    fn clean_unknown_dir_is_kept_whole() {
        let tmp = tempfile::tempdir().unwrap();
        touch(&tmp.path().join("localdata/db.sqlite"));
        let rules = RuleSet::builtin_only();
        let (mut out, mut drops) = (Vec::new(), Vec::new());
        assert!(
            scan(
                &rules,
                tmp.path(),
                "localdata",
                false,
                0,
                &mut out,
                &mut drops
            )
            .unwrap()
        );
        assert!(drops.is_empty());
    }

    #[test]
    fn prune_only_old_cmw_backups() {
        let tmp = tempfile::tempdir().unwrap();
        let mk = |repo: &str, name: &str, manifest: Option<&str>| {
            let d = tmp.path().join(repo).join(name);
            std::fs::create_dir_all(&d).unwrap();
            if let Some(m) = manifest {
                std::fs::write(d.join("manifest.json"), m).unwrap();
            }
            d
        };
        let old = mk("r", "old", Some(r#"{"tool":"cmw","created_unix":1000}"#));
        let fresh = mk(
            "r",
            "fresh",
            Some(r#"{"tool":"cmw","created_unix":999999}"#),
        );
        let keep = mk("r", "keep", Some(r#"{"tool":"cmw","created_unix":1000}"#));
        let other = mk("r", "other", Some(r#"{"tool":"x","created_unix":1000}"#));
        let bare = mk("r", "bare", None);
        let ctx = Ctx::new(true, "test");
        let pruned = prune_at(&ctx, tmp.path(), 7, &keep, 1_000_000);
        assert_eq!(pruned, vec![old.clone()]);
        assert!(!old.exists());
        assert!(fresh.exists() && keep.exists() && other.exists() && bare.exists());
    }

    #[test]
    fn scan_fails_closed_on_unreadable_dir() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        touch(&tmp.path().join("localdata/sub/db.sqlite"));
        let sub = tmp.path().join("localdata/sub");
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o000)).unwrap();
        let rules = RuleSet::builtin_only();
        let (mut out, mut drops) = (Vec::new(), Vec::new());
        let r = scan(
            &rules,
            tmp.path(),
            "localdata",
            false,
            0,
            &mut out,
            &mut drops,
        );
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755)).unwrap();
        if std::fs::read_dir(&sub).is_ok() && r.is_ok() {
            return; // running as root: permissions do not apply
        }
        assert!(r.is_err());
    }

    #[test]
    fn huge_retention_days_does_not_wrap() {
        assert_eq!(cutoff(1_000_000, u64::MAX), 1_000_000 - i64::MAX);
        assert!(cutoff(1_000_000, u64::MAX) < 0);
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path().join("r/fresh");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("manifest.json"),
            r#"{"tool":"cmw","created_unix":999999}"#,
        )
        .unwrap();
        let ctx = Ctx::new(true, "test");
        let keep = tmp.path().join("none");
        assert!(prune_at(&ctx, tmp.path(), u64::MAX, &keep, 1_000_000).is_empty());
        assert!(d.exists());
    }
}
