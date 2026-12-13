//! What to do with each gitignored entry of the main checkout, and how to install deps.
//!
//! The deciding question per entry is "is it still correct after moving to another path?"
//!   clone — relocatable, copy-on-write clone (node_modules, Pods, composer vendor, ...)
//!   copy  — secrets / machine-local config, independent copy per worktree (.env, local.properties, keystores)
//!   regen — path-bound, rebuild with the ecosystem's fast tool (.venv has absolute shebangs)
//!   skip  — build outputs and caches with absolute paths (DerivedData, .cxx, build/, .next)
//!
//! Rules are data. `.cmw.toml` rules are checked before these built-ins; first match wins.

use globset::{GlobBuilder, GlobMatcher};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    Clone,
    Copy,
    Regen,
    Skip,
}

#[derive(Debug, Clone, Serialize)]
pub struct Rule {
    /// Glob matched against the entry's repo-relative path (no trailing slash), e.g. `**/node_modules`.
    pub pattern: String,
    pub strategy: Strategy,
    /// Ecosystem label shown in reports: node, ios, android, expo, php, python, rust, ruby, flutter, env, agent, build, user.
    pub ecosystem: String,
    /// Only match directories (true) or files (false); None matches both.
    pub dir: Option<bool>,
    /// `clean-artifacts` and `rm` may delete matching entries (regenerable caches / build outputs).
    pub reclaimable: bool,
    /// Expo/React Native generated native project (CNG): clone, prune nested skip entries, and
    /// stamp app config hashes so hydrate can warn `stale_native` when they diverge.
    pub native_project: bool,
    /// On-disk proof the entry is what the rule says (e.g. MSBuild output). Only `classify_at`
    /// can check it; `classify` never matches a guarded rule.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guard: Option<Guard>,
    /// `*` stays within one path component. Off by default to keep historical glob semantics.
    #[serde(skip)]
    pub literal_separator: bool,
}

/// Content checks for rules whose name alone does not prove the folder is regenerable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Guard {
    /// `bin/` beside a .NET project, holding only `<Configuration>/<net*>/` folders.
    DotnetBin,
    /// `obj/` beside a .NET project, holding only NuGet restore files and
    /// `<Configuration>/<net*>/` folders.
    DotnetObj,
}

impl Rule {
    fn new(pattern: &str, strategy: Strategy, ecosystem: &str, dir: Option<bool>) -> Self {
        Self {
            pattern: pattern.to_string(),
            strategy,
            ecosystem: ecosystem.to_string(),
            dir,
            reclaimable: false,
            native_project: false,
            guard: None,
            literal_separator: false,
        }
    }
    fn reclaimable(mut self) -> Self {
        self.reclaimable = true;
        self
    }
    fn native(mut self) -> Self {
        self.native_project = true;
        self
    }
    fn guard(mut self, g: Guard) -> Self {
        self.guard = Some(g);
        self
    }
    fn literal_separator(mut self) -> Self {
        self.literal_separator = true;
        self
    }
}

/// Built-in rules for Node, iOS, Android, Expo/React Native, PHP, Python, Rust, Ruby, Flutter.
pub fn builtin() -> Vec<Rule> {
    use Strategy::*;
    const D: Option<bool> = Some(true);
    const F: Option<bool> = Some(false);
    vec![
        // --- Expo / React Native continuous native generation: whole ios/ or android/ ignored.
        Rule::new("**/ios", Clone, "expo", D).native(),
        Rule::new("**/android", Clone, "expo", D).native(),
        // --- Local agent config (Claude Code, Codex, Cursor, ...): follows every worktree so
        // agents get the same skills/agents/settings. Claude Code's own worktrees are never cloned.
        Rule::new("**/.claude/worktrees", Skip, "agent", D),
        Rule::new("**/.claude", Clone, "agent", D),
        Rule::new("**/.claude/**", Clone, "agent", D),
        Rule::new("**/.claude/**", Copy, "agent", F),
        Rule::new("**/.agents", Clone, "agent", D),
        Rule::new("**/.agents/**", Clone, "agent", D),
        Rule::new("**/.agents/**", Copy, "agent", F),
        Rule::new("**/.codex/**", Copy, "agent", F),
        Rule::new("**/.cursor/**", Copy, "agent", F),
        Rule::new("**/.grok/**", Clone, "agent", D),
        Rule::new("**/.grok/**", Copy, "agent", F),
        Rule::new("**/.gemini/**", Copy, "agent", F),
        Rule::new("**/.windsurf/**", Copy, "agent", F),
        Rule::new("**/CLAUDE.local.md", Copy, "agent", F),
        Rule::new("**/.mcp.json", Copy, "agent", F),
        // --- Dependencies (relocatable) -> clone
        Rule::new("**/node_modules", Clone, "node", D),
        Rule::new("**/.yarn/cache", Clone, "node", D),
        Rule::new("**/.pnpm-store", Clone, "node", D),
        Rule::new("**/Pods", Clone, "ios", D),
        Rule::new("**/Carthage", Clone, "ios", D),
        Rule::new("**/vendor", Clone, "php", D),
        Rule::new("**/target", Clone, "rust", D),
        // Content-addressed task caches: relocatable, safe to clone, also safe to delete.
        Rule::new("**/.turbo", Clone, "node", D).reclaimable(),
        Rule::new("**/.nx/cache", Clone, "node", D).reclaimable(),
        // --- Secrets and machine-local config -> independent copy
        Rule::new("**/.env", Copy, "env", F),
        Rule::new("**/.env.*", Copy, "env", F),
        Rule::new("**/*.env", Copy, "env", F),
        Rule::new("**/.envrc", Copy, "env", F),
        Rule::new("**/.dev.vars", Copy, "env", F),
        Rule::new("**/.npmrc", Copy, "node", F),
        Rule::new("**/auth.json", Copy, "php", F),
        Rule::new("**/master.key", Copy, "ruby", F),
        Rule::new("**/local.properties", Copy, "android", F),
        Rule::new("**/google-services.json", Copy, "android", F),
        Rule::new("**/*.keystore", Copy, "android", F),
        Rule::new("**/*.jks", Copy, "android", F),
        Rule::new("**/GoogleService-Info.plist", Copy, "ios", F),
        Rule::new("**/.xcode.env.local", Copy, "ios", F),
        Rule::new("**/*.xcconfig", Copy, "ios", F),
        Rule::new("**/*.p8", Copy, "ios", F),
        Rule::new("**/*.p12", Copy, "ios", F),
        Rule::new("**/*.pem", Copy, "env", F),
        // --- Path-bound environments -> regenerate with the ecosystem tool
        Rule::new("**/.venv", Regen, "python", D),
        Rule::new("**/venv", Regen, "python", D),
        Rule::new("**/.dart_tool", Regen, "flutter", D),
        // --- Build outputs / caches with absolute paths -> skip (and reclaimable)
        Rule::new("**/DerivedData", Skip, "ios", D).reclaimable(),
        Rule::new("**/.build", Skip, "ios", D).reclaimable(),
        Rule::new("**/xcuserdata", Skip, "ios", D),
        Rule::new("**/.cxx", Skip, "android", D).reclaimable(),
        Rule::new("**/.gradle", Skip, "android", D).reclaimable(),
        Rule::new("**/.kotlin", Skip, "android", D).reclaimable(),
        Rule::new("**/build", Skip, "build", D).reclaimable(),
        Rule::new("**/.next", Skip, "node", D).reclaimable(),
        Rule::new("**/.expo", Skip, "expo", D).reclaimable(),
        Rule::new("**/.nuxt", Skip, "node", D).reclaimable(),
        Rule::new("**/.svelte-kit", Skip, "node", D).reclaimable(),
        Rule::new("**/.parcel-cache", Skip, "node", D).reclaimable(),
        Rule::new("**/.vite", Skip, "node", D).reclaimable(),
        Rule::new("**/coverage", Skip, "build", D).reclaimable(),
        // Godot editor cache: re-imported from the project's sources on next open.
        Rule::new("**/.godot", Skip, "godot", D).reclaimable(),
        // .NET build output, only when its contents prove it (see `Guard`): an ignored `bin/`
        // may hold scripts, and a project can send its output elsewhere.
        Rule::new("**/bin", Skip, "dotnet", D)
            .reclaimable()
            .guard(Guard::DotnetBin),
        Rule::new("**/obj", Skip, "dotnet", D)
            .reclaimable()
            .guard(Guard::DotnetObj),
        // Hidden intermediate recordings (e.g. Godot `--write-movie` output before ffmpeg encodes
        // it). Finished videos are not hidden `-tmp` files and stay in backups.
        // Not reclaimable: clean-artifacts only sees top-level ignored entries, and these usually
        // sit inside an ignored output folder.
        Rule::new("**/.*-tmp.{avi,mov,mp4,mkv,webm}", Skip, "media", F).literal_separator(),
        Rule::new("**/dist", Skip, "build", D),
        Rule::new("**/.DS_Store", Skip, "build", F),
        Rule::new("**/*.log", Skip, "build", F),
    ]
}

/// Compiled rule list. Build once per command with `RuleSet::new(user_rules)`.
pub struct RuleSet {
    rules: Vec<(Rule, GlobMatcher)>,
}

impl RuleSet {
    /// `user` rules (from .cmw.toml) take precedence over built-ins.
    pub fn new(user: Vec<Rule>) -> Result<Self, String> {
        let mut rules = Vec::new();
        for r in user.into_iter().chain(builtin()) {
            let m = GlobBuilder::new(&r.pattern)
                .literal_separator(r.literal_separator)
                .build()
                .map_err(|e| format!("invalid rule pattern '{}': {e}", r.pattern))?
                .compile_matcher();
            rules.push((r, m));
        }
        Ok(Self { rules })
    }

    #[cfg(test)]
    pub fn builtin_only() -> Self {
        Self::new(Vec::new()).expect("built-in patterns are valid")
    }

    /// First matching rule for a repo-relative path. A trailing `/` (git's collapsed
    /// directory marker) means the entry is a directory. Guarded rules never match here; use
    /// `classify_at` where the checkout is known.
    pub fn classify(&self, rel: &str, is_dir: bool) -> Option<&Rule> {
        self.find(None, rel, is_dir)
    }

    /// `classify`, also matching guarded rules whose proof holds on disk under `root`.
    pub fn classify_at(&self, root: &Path, rel: &str, is_dir: bool) -> Option<&Rule> {
        self.find(Some(root), rel, is_dir)
    }

    fn find(&self, root: Option<&Path>, rel: &str, is_dir: bool) -> Option<&Rule> {
        let path = rel.trim_end_matches('/');
        let is_dir = is_dir || rel.ends_with('/');
        self.rules
            .iter()
            .find(|(r, m)| {
                r.dir.is_none_or(|d| d == is_dir)
                    && m.is_match(path)
                    && r.guard
                        .is_none_or(|g| root.is_some_and(|root| guard_holds(g, &root.join(path))))
            })
            .map(|(r, _)| r)
    }
}

fn entries(dir: &Path) -> Option<Vec<std::fs::DirEntry>> {
    std::fs::read_dir(dir).ok()?.collect::<Result<_, _>>().ok()
}

fn is_real_dir(e: &std::fs::DirEntry) -> bool {
    e.file_type().is_ok_and(|t| t.is_dir())
}

/// MSBuild's default layout: `<Configuration>/<target framework>/`, e.g. `Debug/net8.0/`.
fn is_config_dir(e: &std::fs::DirEntry) -> bool {
    is_real_dir(e)
        && entries(&e.path()).is_some_and(|sub| {
            !sub.is_empty()
                && sub
                    .iter()
                    .all(|t| is_real_dir(t) && t.file_name().to_string_lossy().starts_with("net"))
        })
}

/// Files NuGet restore writes at the top of `obj/`.
fn is_restore_file(name: &str) -> bool {
    matches!(name, "project.assets.json" | "project.nuget.cache")
        || [".nuget.dgspec.json", ".nuget.g.props", ".nuget.g.targets"]
            .iter()
            .any(|s| name.ends_with(s))
}

/// Build outputs MSBuild writes under `bin/<Config>/<tfm>/`. Anything else (a SQLite file an app
/// created beside its executable, a CSV export) is local data and keeps `bin/` in backups.
const DOTNET_BIN_EXTS: &[&str] = &[
    "dll", "pdb", "exe", "json", "xml", "so", "dylib", "a", "config",
];

/// Every file under `dir`, at any depth, is a build output: a known extension, or an apphost
/// (`Game`, `Game.exe`) next to its `Game.dll`, including those copied from referenced projects.
fn only_build_outputs(dir: &Path) -> bool {
    entries(dir).is_some_and(|items| {
        items.iter().all(|e| {
            let Ok(t) = e.file_type() else {
                return false;
            };
            if t.is_dir() {
                return only_build_outputs(&e.path());
            }
            let name = e.file_name().to_string_lossy().into_owned();
            let apphost = name.strip_suffix(".exe").unwrap_or(&name);
            t.is_file()
                && (Path::new(&name)
                    .extension()
                    .is_some_and(|x| DOTNET_BIN_EXTS.iter().any(|k| x == *k))
                    || dir.join(format!("{apphost}.dll")).is_file())
        })
    })
}

/// Whether `dir` is provably what a guarded rule claims. Anything unexpected, unreadable or
/// symlinked fails the proof, so the folder is kept rather than dropped.
fn guard_holds(g: Guard, dir: &Path) -> bool {
    let beside_project = dir.parent().and_then(entries).is_some_and(|sibs| {
        sibs.iter().any(|e| {
            e.file_type().is_ok_and(|t| t.is_file())
                && Path::new(&e.file_name())
                    .extension()
                    .is_some_and(|x| x == "csproj" || x == "fsproj" || x == "vbproj")
        })
    });
    if !beside_project {
        return false;
    }
    let Some(items) = entries(dir) else {
        return false;
    };
    items.iter().all(|e| match g {
        Guard::DotnetBin => is_config_dir(e) && only_build_outputs(&e.path()),
        Guard::DotnetObj => {
            is_config_dir(e)
                || (e.file_type().is_ok_and(|t| t.is_file())
                    && is_restore_file(&e.file_name().to_string_lossy()))
        }
    })
}

/// How to install or refresh dependencies for one lockfile.
#[derive(Debug, Clone, Serialize)]
pub struct Installer {
    pub ecosystem: &'static str,
    /// Lockfile name (matched anywhere in the tree, tracked files only).
    pub lockfile: &'static str,
    /// Command run in the lockfile's directory. npm deliberately uses `install`, never `ci`:
    /// `npm ci` deletes node_modules and would throw away the clone.
    pub command: &'static [&'static str],
    /// Dependency directory next to the lockfile that hydrate clones. When the lockfile hash
    /// matches main and this dir was cloned, the install is skipped.
    pub dep_dir: Option<&'static str>,
    /// Takes minutes (pod install). Skipped with `--no-slow`; reported as `needs_setup`.
    pub slow: bool,
}

pub fn installers() -> &'static [Installer] {
    const fn i(
        ecosystem: &'static str,
        lockfile: &'static str,
        command: &'static [&'static str],
        dep_dir: Option<&'static str>,
        slow: bool,
    ) -> Installer {
        Installer {
            ecosystem,
            lockfile,
            command,
            dep_dir,
            slow,
        }
    }
    static LIST: &[Installer] = &[
        i(
            "node",
            "package-lock.json",
            &["npm", "install", "--no-audit", "--no-fund"],
            Some("node_modules"),
            false,
        ),
        i(
            "node",
            "pnpm-lock.yaml",
            &["pnpm", "install", "--prefer-offline"],
            Some("node_modules"),
            false,
        ),
        i(
            "node",
            "yarn.lock",
            &["yarn", "install"],
            Some("node_modules"),
            false,
        ),
        i(
            "node",
            "bun.lock",
            &["bun", "install"],
            Some("node_modules"),
            false,
        ),
        i(
            "node",
            "bun.lockb",
            &["bun", "install"],
            Some("node_modules"),
            false,
        ),
        i(
            "php",
            "composer.lock",
            &["composer", "install", "--no-interaction"],
            Some("vendor"),
            false,
        ),
        i(
            "ios",
            "Podfile.lock",
            &["pod", "install"],
            Some("Pods"),
            true,
        ),
        i("python", "uv.lock", &["uv", "sync"], Some(".venv"), false),
        i(
            "python",
            "poetry.lock",
            &["poetry", "install", "--no-interaction"],
            Some(".venv"),
            false,
        ),
        i("ruby", "Gemfile.lock", &["bundle", "install"], None, false),
        i(
            "flutter",
            "pubspec.lock",
            &["flutter", "pub", "get"],
            Some(".dart_tool"),
            false,
        ),
    ];
    LIST
}

/// Files whose content decides whether a cloned Expo/RN native project (ios/, android/) is
/// still valid. Hashed relative to the native dir's parent.
pub const NATIVE_STAMP_FILES: &[&str] = &[
    "app.json",
    "app.config.js",
    "app.config.ts",
    "app.config.mjs",
    "app.config.cjs",
    "package.json",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn s(rs: &RuleSet, p: &str) -> Option<Strategy> {
        rs.classify(p, false).map(|r| r.strategy)
    }

    #[test]
    fn classifies_common_entries() {
        let rs = RuleSet::builtin_only();
        assert_eq!(s(&rs, "node_modules/"), Some(Strategy::Clone));
        assert_eq!(s(&rs, "apps/web/node_modules/"), Some(Strategy::Clone));
        assert_eq!(s(&rs, ".env"), Some(Strategy::Copy));
        assert_eq!(s(&rs, "apps/api/.env.local"), Some(Strategy::Copy));
        assert_eq!(s(&rs, "android/local.properties"), Some(Strategy::Copy));
        assert_eq!(s(&rs, "ios/Pods/"), Some(Strategy::Clone));
        assert_eq!(s(&rs, ".build/DerivedData/"), Some(Strategy::Skip));
        assert_eq!(s(&rs, "android/app/.cxx/"), Some(Strategy::Skip));
        assert_eq!(s(&rs, ".venv/"), Some(Strategy::Regen));
        assert_eq!(s(&rs, "mobile/ios/"), Some(Strategy::Clone));
        assert!(rs.classify("mobile/ios/", false).unwrap().native_project);
        assert_eq!(s(&rs, "random-thing/"), None);
        assert_eq!(s(&rs, ".claude/agents/planner.md"), Some(Strategy::Copy));
        assert_eq!(s(&rs, ".agents/skills/harness/"), Some(Strategy::Clone));
        assert_eq!(s(&rs, ".claude/worktrees/"), Some(Strategy::Skip));
        assert_eq!(s(&rs, "CLAUDE.local.md"), Some(Strategy::Copy));
        assert_eq!(s(&rs, "mobile/.argent/secrets.env"), Some(Strategy::Copy));
    }

    #[test]
    fn godot_cache_and_temp_recordings_are_skipped() {
        let rs = RuleSet::builtin_only();
        assert_eq!(s(&rs, "game/Sealed/.godot/"), Some(Strategy::Skip));
        assert_eq!(s(&rs, "e2e-out/demo/.movie-tmp.avi"), Some(Strategy::Skip));
        assert_eq!(s(&rs, "e2e-out/demo/showcase.mp4"), None);
        assert_eq!(s(&rs, "e2e-out/demo/01-shot.png"), None);
        // A visible recording inside a hidden folder is not a temporary file.
        assert_eq!(s(&rs, ".captures/approved-tmp.mp4"), None);
        assert_eq!(s(&rs, "a/.cache/b/final-tmp.mp4"), None);
    }

    #[test]
    fn dotnet_output_needs_msbuild_layout_beside_a_project() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mk = |p: &str| {
            let p = root.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "x").unwrap();
        };
        mk("game/Game.csproj");
        mk("game/bin/Debug/net8.0/Game.dll");
        mk("game/bin/Debug/net8.0/Game");
        mk("game/bin/Debug/net8.0/Game.deps.json");
        mk("game/bin/Debug/net8.0/fr/Game.resources.dll");
        // Apphost copied from a referenced project, next to its dll.
        mk("game/bin/Debug/net8.0/Sim.dll");
        mk("game/bin/Debug/net8.0/Sim");
        // Valid layout, but the app wrote a database beside its executable.
        mk("app/App.csproj");
        mk("app/bin/Debug/net8.0/App.dll");
        mk("app/bin/Debug/net8.0/local.db");
        // An extensionless file with no matching dll is not an apphost.
        mk("cli/Cli.csproj");
        mk("cli/bin/Debug/net8.0/Cli.dll");
        mk("cli/bin/Debug/net8.0/notes");
        mk("game/obj/project.assets.json");
        mk("game/obj/Game.csproj.nuget.g.props");
        mk("game/obj/Debug/net8.0/Game.dll");
        // Same layout, no project beside it.
        mk("scripts/bin/Debug/net8.0/x.dll");
        // Project beside it, but local files at the top (output sent elsewhere).
        mk("tool/Tool.csproj");
        mk("tool/bin/local-deploy.sh");
        mk("tool/obj/notes.txt");
        // A solution file is not a project.
        mk("sln/All.sln");
        mk("sln/bin/Debug/net8.0/x.dll");
        let rs = RuleSet::builtin_only();
        let at = |p: &str| rs.classify_at(root, p, true).map(|r| r.ecosystem.as_str());
        assert_eq!(at("game/bin/"), Some("dotnet"));
        assert_eq!(at("game/obj/"), Some("dotnet"));
        assert_eq!(at("scripts/bin/"), None);
        assert_eq!(at("tool/bin/"), None);
        assert_eq!(at("app/bin/"), None);
        assert_eq!(at("cli/bin/"), None);
        assert_eq!(at("tool/obj/"), None);
        assert_eq!(at("sln/bin/"), None);
        // Without a checkout to look in, the rule never matches.
        assert_eq!(s(&rs, "game/bin/"), None);
    }

    #[test]
    fn env_rule_keeps_legacy_glob_semantics() {
        let rs = RuleSet::builtin_only();
        assert_eq!(s(&rs, ".env.production/private.json"), Some(Strategy::Copy));
    }

    #[test]
    fn dir_only_rules_ignore_files() {
        let rs = RuleSet::builtin_only();
        // A file literally named `build` is not the build/ output dir.
        assert_eq!(s(&rs, "build"), None);
    }

    #[test]
    fn user_rules_win() {
        let user = vec![Rule {
            pattern: "**/node_modules".into(),
            strategy: Strategy::Skip,
            ecosystem: "user".into(),
            dir: None,
            reclaimable: false,
            native_project: false,
            guard: None,
            literal_separator: false,
        }];
        let rs = RuleSet::new(user).unwrap();
        assert_eq!(s(&rs, "node_modules/"), Some(Strategy::Skip));
    }
}
