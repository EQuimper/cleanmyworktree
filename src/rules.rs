//! What to do with each gitignored entry of the main checkout, and how to install deps.
//!
//! The deciding question per entry is "is it still correct after moving to another path?"
//!   clone — relocatable, copy-on-write clone (node_modules, Pods, composer vendor, ...)
//!   copy  — secrets / machine-local config, independent copy per worktree (.env, local.properties, keystores)
//!   regen — path-bound, rebuild with the ecosystem's fast tool (.venv has absolute shebangs)
//!   skip  — build outputs and caches with absolute paths (DerivedData, .cxx, build/, .next)
//!
//! Rules are data. `.cmw.toml` rules are checked before these built-ins; first match wins.

use globset::{Glob, GlobBuilder, GlobMatcher, GlobSet, GlobSetBuilder};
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
    /// File-name globs, one of which must name a file next to the entry (e.g. `*.csproj` for
    /// `bin/`). Only `classify_at` can check this; `classify` never matches such a rule.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub beside: Vec<String>,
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
            beside: Vec::new(),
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
    fn beside(mut self, names: &[&str]) -> Self {
        self.beside = names.iter().map(|n| n.to_string()).collect();
        self
    }
}

/// Project files that mark a directory as a .NET project; its `bin/` and `obj/` are build output.
/// Solution files are left out: a solution folder's `bin/` is not MSBuild output.
const DOTNET_PROJECT: &[&str] = &["*.csproj", "*.fsproj", "*.vbproj"];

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
        // .NET build output, only next to a project file: a bare ignored `bin/` may hold scripts.
        Rule::new("**/bin", Skip, "dotnet", D)
            .reclaimable()
            .beside(DOTNET_PROJECT),
        Rule::new("**/obj", Skip, "dotnet", D)
            .reclaimable()
            .beside(DOTNET_PROJECT),
        // Hidden intermediate recordings (e.g. Godot `--write-movie` output before ffmpeg encodes
        // it). Finished videos are not hidden `-tmp` files and stay in backups.
        // Not reclaimable: clean-artifacts only sees top-level ignored entries, and these usually
        // sit inside an ignored output folder.
        Rule::new("**/.*-tmp.{avi,mov,mp4,mkv,webm}", Skip, "media", F),
        Rule::new("**/dist", Skip, "build", D),
        Rule::new("**/.DS_Store", Skip, "build", F),
        Rule::new("**/*.log", Skip, "build", F),
    ]
}

/// Compiled rule list. Build once per command with `RuleSet::new(user_rules)`.
pub struct RuleSet {
    rules: Vec<(Rule, GlobMatcher, Option<GlobSet>)>,
}

impl RuleSet {
    /// `user` rules (from .cmw.toml) take precedence over built-ins.
    pub fn new(user: Vec<Rule>) -> Result<Self, String> {
        let mut rules = Vec::new();
        let user = user.into_iter().map(|r| (r, false));
        // Built-ins: `*` stays within one path component (`**` still spans folders), so
        // `**/.*-tmp.mp4` cannot reach `.captures/approved-tmp.mp4`. User globs keep the
        // historical semantics.
        let builtin = builtin().into_iter().map(|r| (r, true));
        for (r, literal_separator) in user.chain(builtin) {
            let m = GlobBuilder::new(&r.pattern)
                .literal_separator(literal_separator)
                .build()
                .map_err(|e| format!("invalid rule pattern '{}': {e}", r.pattern))?
                .compile_matcher();
            let beside = if r.beside.is_empty() {
                None
            } else {
                let mut b = GlobSetBuilder::new();
                for n in &r.beside {
                    b.add(Glob::new(n).map_err(|e| format!("invalid beside glob '{n}': {e}"))?);
                }
                Some(
                    b.build()
                        .map_err(|e| format!("invalid beside globs: {e}"))?,
                )
            };
            rules.push((r, m, beside));
        }
        Ok(Self { rules })
    }

    #[cfg(test)]
    pub fn builtin_only() -> Self {
        Self::new(Vec::new()).expect("built-in patterns are valid")
    }

    /// First matching rule for a repo-relative path. A trailing `/` (git's collapsed
    /// directory marker) means the entry is a directory. Rules that need a sibling file
    /// (`beside`) never match here; use `classify_at` where the checkout is known.
    pub fn classify(&self, rel: &str, is_dir: bool) -> Option<&Rule> {
        self.find(None, rel, is_dir)
    }

    /// `classify`, also matching `beside` rules by looking next to `root/rel` on disk.
    pub fn classify_at(&self, root: &Path, rel: &str, is_dir: bool) -> Option<&Rule> {
        self.find(Some(root), rel, is_dir)
    }

    fn find(&self, root: Option<&Path>, rel: &str, is_dir: bool) -> Option<&Rule> {
        let path = rel.trim_end_matches('/');
        let is_dir = is_dir || rel.ends_with('/');
        self.rules
            .iter()
            .find(|(r, m, beside)| {
                r.dir.is_none_or(|d| d == is_dir)
                    && m.is_match(path)
                    && beside
                        .as_ref()
                        .is_none_or(|set| root.is_some_and(|root| has_sibling(root, path, set)))
            })
            .map(|(r, _, _)| r)
    }
}

/// True when the directory holding `root/rel` contains a file whose name matches `set`.
/// Unreadable directories count as no match, so the entry is kept rather than dropped.
fn has_sibling(root: &Path, rel: &str, set: &GlobSet) -> bool {
    let Some(parent) = root.join(rel).parent().map(Path::to_path_buf) else {
        return false;
    };
    let Ok(rd) = std::fs::read_dir(parent) else {
        return false;
    };
    rd.flatten()
        .any(|e| e.file_type().is_ok_and(|t| t.is_file()) && set.is_match(e.file_name()))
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
    fn dotnet_output_needs_a_project_file_beside_it() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("game/bin")).unwrap();
        std::fs::create_dir_all(root.join("scripts/bin")).unwrap();
        std::fs::write(root.join("game/Game.csproj"), "<Project />").unwrap();
        std::fs::create_dir_all(root.join("sln/bin")).unwrap();
        std::fs::write(root.join("sln/All.sln"), "").unwrap();
        let rs = RuleSet::builtin_only();
        let at = |p: &str| rs.classify_at(root, p, true).map(|r| r.ecosystem.as_str());
        assert_eq!(at("game/bin/"), Some("dotnet"));
        assert_eq!(at("game/obj/"), Some("dotnet"));
        assert_eq!(at("scripts/bin/"), None);
        assert_eq!(at("sln/bin/"), None);
        // Without a checkout to look in, the rule never matches.
        assert_eq!(s(&rs, "game/bin/"), None);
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
            beside: Vec::new(),
        }];
        let rs = RuleSet::new(user).unwrap();
        assert_eq!(s(&rs, "node_modules/"), Some(Strategy::Skip));
    }
}
