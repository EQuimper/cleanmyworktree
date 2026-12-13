mod common;
use common::*;
use predicates::prelude::*;
use std::io::Write;
use std::process::Stdio;

fn stdout(o: &std::process::Output) -> String {
    String::from_utf8_lossy(&o.stdout).to_string()
}

fn gone(p: &std::path::Path) -> bool {
    for _ in 0..50 {
        if !p.exists() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    false
}

#[test]
fn new_plain_prints_path_and_hydrates() {
    let sb = Sandbox::new();
    let wt = sb.wt("wt");
    let out = sb.run(&["new", "feat/x", "--path", s(&wt)]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(stdout(&out), format!("{}\n", wt.display()));
    assert!(wt.join("node_modules/pkg/index.js").exists());
    assert!(wt.join(".env").exists());
    assert!(!wt.join("build").exists());
    let again = sb.run(&["new", "feat/x", "--path", s(&wt)]);
    assert_eq!(again.status.code(), Some(0));
    assert_eq!(stdout(&again), format!("{}\n", wt.display()));
}

#[test]
fn new_json_envelope() {
    let sb = Sandbox::new();
    let wt = sb.wt("wt");
    let (code, v) = sb.json(&["new", "feat/x", "--path", s(&wt)]);
    assert_eq!(code, 0);
    assert_eq!(v["ok"], true);
    assert_eq!(v["command"], "new");
    assert_eq!(v["data"]["path"], s(&wt));
    assert_eq!(v["data"]["created"], true);
    assert_eq!(v["data"]["hydrate"]["ready"], true);
    assert!(v["warnings"].is_array());
}

#[test]
fn new_json_via_env_var() {
    let sb = Sandbox::new();
    let wt2 = sb.wt("wt2");
    let out = sb
        .cmd()
        .env("CMW_JSON", "1")
        .args(["new", "feat/y", "--path", s(&wt2)])
        .output()
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(v["command"], "new");
    assert_eq!(v["data"]["created"], true);
    assert_eq!(v["data"]["hydrate"]["ready"], true);
    assert!(v["warnings"].is_array());
}

#[test]
fn usage_error_json() {
    let sb = Sandbox::new();
    let (code, v) = sb.json(&["new"]);
    assert_eq!(code, 2);
    assert_eq!(v["ok"], false);
    assert_eq!(v["error"]["kind"], "usage");
}

#[test]
fn path_found_and_not_found() {
    let sb = Sandbox::new();
    let wt = sb.new_wt("feat/x", "wt", &[]);
    let out = sb.run(&["path", "feat/x"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(stdout(&out), format!("{}\n", wt.display()));
    let out = sb.run(&["path", "nope"]);
    assert_eq!(out.status.code(), Some(4));
    let (code, v) = sb.json(&["path", "nope"]);
    assert_eq!(code, 4);
    assert_eq!(v["error"]["kind"], "not_found");
}

#[test]
fn ls_lists_both() {
    let sb = Sandbox::new();
    let wt = sb.new_wt("feat/x", "wt", &[]);
    let (code, v) = sb.json(&["ls"]);
    assert_eq!(code, 0);
    let wts = v["data"]["repos"][0]["worktrees"].as_array().unwrap();
    assert_eq!(wts.len(), 2);
    let main = wts
        .iter()
        .find(|w| w["path"] == s(&sb.main))
        .expect("main listed");
    assert_eq!(main["is_main"], true);
    let new = wts.iter().find(|w| w["path"] == s(&wt)).expect("wt listed");
    assert_eq!(new["is_main"], false);
    assert_eq!(new["hydrated"], true);
}

#[test]
fn rm_refuses_dirty() {
    let sb = Sandbox::new();
    let wt = sb.new_wt("feat/x", "wt", &[]);
    write(&wt.join("README.md"), "changed\n");
    let out = sb.run(&["rm", "feat/x"]);
    assert_eq!(out.status.code(), Some(3));
    let (code, v) = sb.json(&["rm", "feat/x"]);
    assert_eq!(code, 3);
    assert_eq!(v["error"]["kind"], "refused");
    assert!(v["error"]["hint"].as_str().unwrap().contains("--force"));
    assert!(wt.exists());
}

#[test]
fn rm_refuses_unmerged_with_remote() {
    let sb = Sandbox::new();
    let bare = sb.root.join("origin.git");
    std::fs::create_dir_all(&bare).unwrap();
    git(&bare, &["init", "-q", "--bare", "-b", "main"]);
    git(&sb.main, &["remote", "add", "origin", s(&bare)]);
    git(&sb.main, &["push", "-q", "origin", "main"]);
    let wt = sb.new_wt("feat/x", "wt", &[]);
    sb.commit(&wt, "f.txt", "f\n", "unpushed work");
    let out = sb.run(&["rm", "feat/x"]);
    assert_eq!(
        out.status.code(),
        Some(3),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(wt.exists());
}

#[test]
fn rm_happy_path_merged() {
    let sb = Sandbox::new();
    let wt = sb.new_wt("feat/x", "wt", &[]);
    sb.merge_branch(&wt, "feat/x");
    let out = sb.run(&["rm", "feat/x"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(gone(&wt));
    let branches = git(&sb.main, &["branch", "--list", "feat/x"]);
    assert!(
        branches.trim().is_empty(),
        "branch still present: {branches}"
    );
    let list = git(&sb.main, &["worktree", "list"]);
    assert!(!list.contains(s(&wt)), "{list}");
}

#[test]
fn gc_dry_run_and_yes() {
    let sb = Sandbox::new();
    let merged = sb.new_wt("feat/merged", "wt-merged", &[]);
    sb.merge_branch(&merged, "feat/merged");
    let fresh = sb.new_wt("feat/fresh", "wt-fresh", &[]);

    let (code, v) = sb.json(&["gc"]);
    assert_eq!(code, 0);
    assert_eq!(v["data"]["dry_run"], true);
    let would = v["data"]["would_remove"].as_array().unwrap();
    assert!(would.iter().any(|i| i["path"] == s(&merged)), "{v}");
    assert!(!would.iter().any(|i| i["path"] == s(&fresh)), "{v}");
    assert!(merged.exists());

    let (code, v) = sb.json(&["gc", "--yes"]);
    assert_eq!(code, 0);
    assert!(v["data"]["freed_bytes"].is_number(), "{v}");
    assert!(
        v["data"]["removed"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["path"] == s(&merged))
    );
    assert!(gone(&merged));
    assert!(fresh.exists());
}

#[test]
fn rm_main_refused() {
    let sb = Sandbox::new();
    let out = sb.run(&["rm", s(&sb.main)]);
    assert_eq!(out.status.code(), Some(3));
}

#[test]
fn env_sync_copied_kept_force() {
    let sb = Sandbox::new();
    let wt = sb.new_wt("feat/x", "wt", &[]);
    let status = |v: &serde_json::Value| -> String {
        v["data"]["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["path"] == ".env")
            .unwrap()["status"]
            .as_str()
            .unwrap()
            .to_string()
    };
    // (a) missing -> copied
    std::fs::remove_file(wt.join(".env")).unwrap();
    let (code, v) = sb.json(&["env", "sync", s(&wt)]);
    assert_eq!(code, 0);
    assert_eq!(status(&v), "copied");
    assert_eq!(
        std::fs::read_to_string(wt.join(".env")).unwrap(),
        "SECRET=1\n"
    );
    // (b) both differ -> kept + warning
    write(&sb.main.join(".env"), "SECRET=main\n");
    write(&wt.join(".env"), "SECRET=wt\n");
    let (_, v) = sb.json(&["env", "sync", s(&wt)]);
    assert_eq!(status(&v), "kept");
    assert!(!v["warnings"].as_array().unwrap().is_empty());
    assert_eq!(
        std::fs::read_to_string(wt.join(".env")).unwrap(),
        "SECRET=wt\n"
    );
    let (_, v) = sb.json(&["env", "sync", s(&wt), "--force"]);
    assert_eq!(status(&v), "overwritten");
    assert_eq!(
        std::fs::read_to_string(wt.join(".env")).unwrap(),
        "SECRET=main\n"
    );
}

#[test]
fn clean_artifacts_dry_and_yes() {
    let sb = Sandbox::new();
    let wt = sb.new_wt("feat/x", "wt", &[]);
    write(&wt.join("build/out.txt"), "artifact\n");
    let (code, v) = sb.json(&["clean-artifacts", "--idle", "0"]);
    assert_eq!(code, 0);
    assert_eq!(v["data"]["dry_run"], true);
    let listed = v["data"]["worktrees"].to_string();
    assert!(listed.contains("build"), "{v}");
    assert!(wt.join("build").exists());

    let (code, _) = sb.json(&["clean-artifacts", "--idle", "0", "--yes"]);
    assert_eq!(code, 0);
    assert!(gone(&wt.join("build")));
    assert!(wt.join("README.md").exists());
    assert!(wt.join(".gitignore").exists());
    assert!(wt.join("node_modules/pkg/index.js").exists());
}

#[test]
fn hydrate_dry_run_writes_nothing() {
    let sb = Sandbox::new();
    let wt = sb.new_wt("feat/x", "wt", &["--no-hydrate"]);
    assert!(!wt.join(".env").exists());
    let (code, v) = sb.json(&["hydrate", "--dry-run", s(&wt)]);
    assert_eq!(code, 0);
    let entries = v["data"]["entries"].as_array().unwrap();
    let action = |p: &str| {
        entries
            .iter()
            .find(|e| e["path"] == p)
            .map(|e| e["action"].as_str().unwrap().to_string())
    };
    assert_eq!(
        action("node_modules/").as_deref(),
        Some("would_clone"),
        "{v}"
    );
    assert_eq!(action(".env").as_deref(), Some("would_copy"), "{v}");
    assert!(!wt.join(".env").exists());
    assert!(!wt.join("node_modules").exists());
}

#[test]
fn shell_init_zsh() {
    let sb = Sandbox::new();
    sb.cmd()
        .args(["shell-init", "zsh"])
        .assert()
        .success()
        .stdout(predicate::str::contains("command cmw path"));
}

#[test]
fn skill_print_and_install() {
    let sb = Sandbox::new();
    sb.cmd()
        .args(["skill", "print"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--json"));
    let dir = sb.root.join("skills/cmw");
    let (code, v) = sb.json(&["skill", "install", "--dir", s(&dir)]);
    assert_eq!(code, 0);
    assert_eq!(v["data"]["status"], "created");
    assert!(dir.join("SKILL.md").exists());
    let (_, v) = sb.json(&["skill", "install", "--dir", s(&dir)]);
    assert_eq!(v["data"]["status"], "unchanged");
}

#[test]
fn hook_claude_create() {
    let sb = Sandbox::new();
    let payload = format!(
        r#"{{"session_id":"s","transcript_path":"/tmp/t","cwd":"{}","hook_event_name":"WorktreeCreate","name":"hook-wt"}}"#,
        sb.main.display()
    );
    let mut child = sb
        .std_cmd(&["hook", "claude-create"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = stdout(&out);
    let last = text.lines().rev().find(|l| !l.trim().is_empty()).unwrap();
    let p = std::path::Path::new(last);
    assert!(p.is_absolute(), "{last}");
    assert!(p.exists(), "{last}");
    assert!(p.starts_with(sb.cmw_home.join("worktrees")), "{last}");
}

#[test]
fn concurrent_new() {
    let sb = Sandbox::new();
    let (a, b) = (sb.wt("wa"), sb.wt("wb"));
    let c1 = sb
        .std_cmd(&["new", "feat/a", "--path", s(&a)])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let c2 = sb
        .std_cmd(&["new", "feat/b", "--path", s(&b)])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    for c in [c1, c2] {
        let o = c.wait_with_output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
    assert!(a.join(".git").exists() && b.join(".git").exists());
    let list = git(&sb.main, &["worktree", "list"]);
    assert!(list.contains(s(&a)) && list.contains(s(&b)), "{list}");
}

#[test]
fn shell_init_stays_raw_with_cmw_json() {
    let sb = common::Sandbox::new();
    let out = sb
        .cmd()
        .env("CMW_JSON", "1")
        .args(["shell-init", "zsh"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("command cmw path"),
        "expected raw script, got: {text}"
    );
    assert!(!text.trim_start().starts_with('{'));
}

#[test]
fn rm_refuses_worktree_with_missing_git_file() {
    let sb = Sandbox::new();
    let wt = sb.new_wt("feat/broken", "brk", &[]);
    write(&wt.join("precious"), "keep me\n");
    std::fs::remove_file(wt.join(".git")).unwrap();
    let out = sb.run(&["rm", "feat/broken"]);
    assert_eq!(
        out.status.code(),
        Some(3),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("--force"));
    assert!(wt.join("precious").exists());
}

#[test]
fn bare_cmw_without_a_terminal_prints_help_and_exits_2() {
    // Agents and pipes never get the TUI: the pre-TUI contract (help on stderr, exit 2) holds.
    let sb = Sandbox::new();
    let out = sb.run(&[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("Usage: cmw"), "{err}");
}

#[test]
fn bare_cmw_json_is_a_usage_error() {
    let sb = Sandbox::new();
    let (code, v) = sb.json(&[]);
    assert_eq!(code, 2);
    assert_eq!(v["ok"], false);
    assert_eq!(v["error"]["kind"], "usage");
}

/// Serve one canned HTTP response per connection, like GitHub's `releases/latest` redirect.
fn fake_releases(status_line: &'static str, location: &'static str) -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            let _ = write!(
                stream,
                "HTTP/1.1 {status_line}\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
        }
    });
    format!("http://{addr}/EQuimper/cleanmyworktree/releases/latest")
}

#[test]
fn update_check_reports_a_newer_release() {
    let sb = Sandbox::new();
    let url = fake_releases(
        "302 Found",
        "https://github.com/EQuimper/cleanmyworktree/releases/tag/v99.0.0",
    );
    let out = sb
        .cmd()
        .args(["--json", "update", "--check"])
        .env("CMW_UPDATE_URL", &url)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["data"]["latest"], "99.0.0");
    assert_eq!(v["data"]["update_available"], true);
    assert_eq!(v["data"]["updated"], false);
}

#[test]
fn update_refuses_for_a_source_build_with_a_fix() {
    // Test binaries live in target/, i.e. not installed by Homebrew, the installer or cargo.
    let sb = Sandbox::new();
    let url = fake_releases(
        "302 Found",
        "https://github.com/EQuimper/cleanmyworktree/releases/tag/v99.0.0",
    );
    let out = sb
        .cmd()
        .args(["--json", "update"])
        .env("CMW_UPDATE_URL", &url)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["error"]["kind"], "refused");
    assert!(
        v["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("brew install")
    );
}

#[test]
fn update_with_no_release_is_up_to_date_and_offline_failure_is_an_error() {
    let sb = Sandbox::new();
    let url = fake_releases("404 Not Found", "");
    let out = sb
        .cmd()
        .args(["update"])
        .env("CMW_UPDATE_URL", &url)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out.stdout).contains("no published release"));

    let (code, v) = {
        let out = sb
            .cmd()
            .args(["--json", "update"])
            .env("CMW_UPDATE_URL", "http://127.0.0.1:9/")
            .output()
            .unwrap();
        (
            out.status.code().unwrap(),
            serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap(),
        )
    };
    assert_eq!(code, 1);
    assert_eq!(v["ok"], false);
}

fn fake_agents(sb: &Sandbox) {
    std::fs::create_dir_all(sb.home.join(".claude")).unwrap();
    std::fs::create_dir_all(sb.home.join(".codex")).unwrap();
}

#[test]
fn agents_status_json() {
    let sb = Sandbox::new();
    fake_agents(&sb);
    let (code, v) = sb.json(&["agents"]);
    assert_eq!(code, 0);
    assert_eq!(v["command"], "agents");
    let agents = v["data"]["agents"].as_array().unwrap();
    let by = |id: &str| agents.iter().find(|a| a["id"] == id).unwrap();
    assert_eq!(by("claude")["detected"], true);
    assert_eq!(by("claude")["skill"]["status"], "missing");
    assert_eq!(by("claude")["hooks"], "off");
    assert_eq!(by("codex")["detected"], true);
    assert!(by("codex").get("hooks").is_none());
    assert!(
        by("codex")["skill"]["path"]
            .as_str()
            .unwrap()
            .ends_with(".agents/skills/cmw/SKILL.md")
    );
    assert_eq!(by("grok")["detected"], false);
    assert_eq!(by("t3")["detected"], false);
    assert_eq!(by("t3")["worktree_setup"], "cmw hydrate");
    assert!(by("t3").get("skill").is_none());
    assert_eq!(v["data"]["prompt"], "cmw agents prompt --copy");
    // Envelope order is ok, command, data, warnings.
    let keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
    assert_eq!(keys, ["ok", "command", "data", "warnings"]);
}

#[test]
fn agents_install_creates_then_unchanged() {
    let sb = Sandbox::new();
    fake_agents(&sb);
    let (code, v) = sb.json(&["agents", "install"]);
    assert_eq!(code, 0);
    let skills = v["data"]["skills"].as_array().unwrap();
    assert_eq!(skills.len(), 2);
    assert!(skills.iter().all(|s| s["status"] == "created"));
    assert!(v["data"]["claude_hooks"].is_null());
    assert!(sb.home.join(".claude/skills/cmw/SKILL.md").exists());
    assert!(sb.home.join(".agents/skills/cmw/SKILL.md").exists());
    assert!(!sb.home.join(".grok").exists());
    let (_, v) = sb.json(&["agents", "install"]);
    assert!(
        v["data"]["skills"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["status"] == "unchanged")
    );
    let (_, v) = sb.json(&["agents"]);
    assert_eq!(v["data"]["agents"][0]["skill"]["status"], "installed");
}

#[test]
fn agents_install_refresh_and_hooks_flag() {
    let sb = Sandbox::new();
    fake_agents(&sb);
    let (_, v) = sb.json(&["agents", "install", "--refresh"]);
    assert_eq!(v["data"]["skills"].as_array().unwrap().len(), 0);
    assert!(!sb.home.join(".claude/skills").exists());
    let (_, v) = sb.json(&["agents", "install", "--agent", "grok", "--claude-hooks"]);
    assert_eq!(v["data"]["skills"][0]["agent"], "grok");
    assert_eq!(v["data"]["claude_hooks"]["status"], "added");
    let v013 = include_str!("fixtures/SKILL-v0.1.3.md");
    write(&sb.home.join(".grok/skills/cmw/SKILL.md"), v013);
    let (_, v) = sb.json(&["agents", "install", "--refresh"]);
    assert_eq!(v["data"]["skills"][0]["status"], "updated");
    // An edited skill survives `--refresh` (which `cmw update` runs).
    let edited = format!("{v013}\n## Mine\n");
    write(&sb.home.join(".grok/skills/cmw/SKILL.md"), &edited);
    let (_, v) = sb.json(&["agents", "install", "--refresh"]);
    assert_eq!(v["data"]["skills"][0]["status"], "skipped");
    assert_eq!(
        std::fs::read_to_string(sb.home.join(".grok/skills/cmw/SKILL.md")).unwrap(),
        edited
    );
}

#[test]
fn agents_prompt_matches_asset() {
    let sb = Sandbox::new();
    let (code, v) = sb.json(&["agents", "prompt"]);
    assert_eq!(code, 0);
    let asset = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/assets/agent/prompt.md"
    ))
    .unwrap();
    assert_eq!(v["data"]["text"], asset.as_str());
}

#[test]
fn hook_claude_install_is_idempotent() {
    let sb = Sandbox::new();
    let (code, v) = sb.json(&["hook", "claude", "--install"]);
    assert_eq!(code, 0);
    assert_eq!(v["data"]["status"], "added");
    let settings = sb.home.join(".claude/settings.json");
    assert_eq!(v["data"]["path"], s(&settings));
    let (_, v) = sb.json(&["hook", "claude", "--install"]);
    assert_eq!(v["data"]["status"], "unchanged");
    let (_, v) = sb.json(&["agents"]);
    assert_eq!(v["data"]["agents"][0]["hooks"], "on");
}

#[test]
fn hook_claude_install_project_and_invalid_settings() {
    let sb = Sandbox::new();
    let (code, v) = sb.json(&["hook", "claude", "--install", "--project"]);
    assert_eq!(code, 0);
    assert_eq!(v["data"]["path"], s(&sb.main.join(".claude/settings.json")));
    write(&sb.home.join(".claude/settings.json"), "{oops");
    let (code, v) = sb.json(&["hook", "claude", "--install"]);
    assert_eq!(code, 1);
    assert_eq!(v["ok"], false);
    assert!(v["error"]["hint"].is_string());
    assert_eq!(
        std::fs::read_to_string(sb.home.join(".claude/settings.json")).unwrap(),
        "{oops"
    );
}

#[test]
fn skill_install_without_dir_installs_for_agents() {
    let sb = Sandbox::new();
    fake_agents(&sb);
    let (code, v) = sb.json(&["skill", "install"]);
    assert_eq!(code, 0);
    assert_eq!(v["data"]["skills"].as_array().unwrap().len(), 2);
}

/// The landing page playground prints this help text and output. After changing src/cli.rs,
/// run `cargo build --release && python3 website/scripts/cli-snapshot.py`.
#[test]
fn website_playground_matches_cli() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("website/src/lib/cli-snapshot.json");
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let run = |args: Vec<&str>| {
        let out = std::process::Command::new(assert_cmd::cargo::cargo_bin("cmw"))
            .args(&args)
            .env_remove("CMW_JSON")
            .output()
            .unwrap();
        assert!(out.status.success(), "cmw {args:?} failed");
        stdout(&out).trim_end().to_string()
    };
    // The playground reads these keys; the script and this list must agree.
    let keys = |section: &str| {
        let mut k: Vec<&str> = saved[section]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        k.sort_unstable();
        k
    };
    let mut help = vec![
        "",
        "agents",
        "agents install",
        "agents prompt",
        "clean-artifacts",
        "env",
        "env sync",
        "gc",
        "hook",
        "hook claude",
        "hydrate",
        "ls",
        "new",
        "path",
        "rm",
        "shell-init",
        "skill",
        "skill install",
        "skill print",
        "update",
    ];
    help.sort_unstable();
    assert_eq!(keys("help"), help, "help commands in cli-snapshot.json");
    let mut output = vec![
        "hook claude",
        "shell-init bash",
        "shell-init fish",
        "shell-init zsh",
        "skill print",
        "skill print --agents-md",
    ];
    output.sort_unstable();
    assert_eq!(keys("output"), output, "outputs in cli-snapshot.json");
    for (cmd, entry) in saved["help"].as_object().unwrap() {
        let args = |flag| cmd.split_whitespace().chain([flag]).collect::<Vec<_>>();
        let long = entry["long"].as_str().unwrap();
        let short = entry["short"].as_str().unwrap_or(long);
        assert_eq!(
            run(args("--help")),
            long,
            "`cmw {cmd} --help` changed; regenerate cli-snapshot.json"
        );
        assert_eq!(
            run(args("-h")),
            short,
            "`cmw {cmd} -h` changed; regenerate cli-snapshot.json"
        );
    }
    for (cmd, text) in saved["output"].as_object().unwrap() {
        let args = cmd.split_whitespace().collect();
        assert_eq!(
            run(args),
            text.as_str().unwrap(),
            "`cmw {cmd}` changed; regenerate cli-snapshot.json"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// rm --backup
// ---------------------------------------------------------------------------------------------

/// Main repo gets two tracked files and a `localdata/` ignore; returns a hydrated worktree with
/// staged + unstaged edits, an untracked file and ignored files of every kind.
fn backup_fixture(sb: &Sandbox) -> std::path::PathBuf {
    sb.commit(&sb.main, "a.txt", "a1\n", "add a");
    sb.commit(&sb.main, "b.txt", "b1\n", "add b");
    write(
        &sb.main.join(".gitignore"),
        "node_modules/\n.env\nbuild/\nios/\nlocaldata/\n",
    );
    git(&sb.main, &["commit", "-qam", "ignore localdata"]);
    let wt = sb.new_wt("feat/bk", "wt", &[]);
    write(&wt.join("a.txt"), "a2 staged\n");
    git(&wt, &["add", "a.txt"]);
    write(&wt.join("b.txt"), "b2 unstaged\n");
    write(&wt.join("notes.txt"), "remember\n");
    write(&wt.join("build/out.o"), "obj\n");
    write(&wt.join("localdata/db.sqlite"), "rows\n");
    wt
}

fn backup_dir(v: &serde_json::Value) -> std::path::PathBuf {
    std::path::PathBuf::from(v["data"]["backup"]["path"].as_str().unwrap())
}

#[test]
fn rm_backup_saves_local_work_and_skips_deps() {
    let sb = Sandbox::new();
    let wt = backup_fixture(&sb);
    let head = git(&sb.main, &["rev-parse", "HEAD"]).trim().to_string();
    let (code, v) = sb.json(&["rm", s(&wt), "--force", "--backup"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["data"]["removed"], true);
    assert!(!wt.exists());

    let dir = backup_dir(&v);
    assert!(dir.starts_with(sb.cmw_home.join("backups/main")), "{dir:?}");
    assert!(dir.file_name().unwrap().to_str().unwrap().ends_with("-wt"));
    for f in [
        "staged.patch",
        "unstaged.patch",
        "manifest.json",
        "README.txt",
    ] {
        assert!(dir.join(f).is_file(), "{f}");
    }
    for f in ["notes.txt", ".env", "localdata/db.sqlite"] {
        assert!(dir.join("files").join(f).is_file(), "{f}");
    }
    assert!(!dir.join("files/node_modules").exists());
    assert!(!dir.join("files/build").exists());
    assert!(!dir.join("head.bundle").exists());

    let m: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(m["tool"], "cmw");
    assert_eq!(m["head"], head.as_str());
    assert_eq!(m["branch"], "feat/bk");
    let dropped: Vec<&str> = m["dropped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["path"].as_str().unwrap())
        .collect();
    assert!(
        dropped.contains(&"node_modules") && dropped.contains(&"build"),
        "{dropped:?}"
    );
    assert_eq!(v["data"]["backup"]["staged_patch"], true);
    assert_eq!(v["data"]["backup"]["head_bundle"], false);
    assert!(v["data"]["backups_pruned"].as_array().unwrap().is_empty());

    // The patches reproduce the work on a fresh worktree at the same commit.
    let fresh = sb.wt("fresh");
    git(&sb.main, &["worktree", "add", "--detach", s(&fresh), &head]);
    git(&fresh, &["apply", "--index", s(&dir.join("staged.patch"))]);
    git(&fresh, &["apply", s(&dir.join("unstaged.patch"))]);
    assert_eq!(
        std::fs::read_to_string(fresh.join("a.txt")).unwrap(),
        "a2 staged\n"
    );
    assert_eq!(
        std::fs::read_to_string(fresh.join("b.txt")).unwrap(),
        "b2 unstaged\n"
    );
    assert!(git(&fresh, &["diff", "--cached", "--name-only"]).contains("a.txt"));
}

#[test]
fn rm_backup_human_line() {
    let sb = Sandbox::new();
    let wt = backup_fixture(&sb);
    let out = sb.run(&["rm", s(&wt), "--force", "--backup"]);
    assert_eq!(out.status.code(), Some(0));
    let text = stdout(&out);
    let line = text.lines().find(|l| l.contains("backup:")).expect(&text);
    assert!(
        line.contains("files,") && line.contains("skipped"),
        "{line}"
    );
}

#[test]
fn rm_backup_dry_run_writes_nothing() {
    let sb = Sandbox::new();
    let wt = backup_fixture(&sb);
    let (code, v) = sb.json(&["rm", s(&wt), "--force", "--backup", "--dry-run"]);
    assert_eq!(code, 0, "{v}");
    assert!(wt.exists());
    assert!(!sb.cmw_home.join("backups").exists());
    let b = &v["data"]["backup"];
    assert!(b["files"].as_u64().unwrap() >= 3, "{b}");
    assert_eq!(b["staged_patch"], true);
    assert!(!backup_dir(&v).exists());
    // Without --backup the key is absent.
    let (_, v) = sb.json(&["rm", s(&wt), "--force", "--dry-run"]);
    assert!(v["data"].get("backup").is_none());
}

#[test]
fn rm_backup_bundles_unpushed_detached_commits() {
    let sb = Sandbox::new();
    let wt = sb.wt("det");
    git(&sb.main, &["worktree", "add", "--detach", s(&wt)]);
    sb.commit(&wt, "lost.txt", "only here\n", "detached work");
    let (code, v) = sb.json(&["rm", s(&wt), "--force", "--backup"]);
    assert_eq!(code, 0, "{v}");
    let bundle = backup_dir(&v).join("head.bundle");
    assert!(bundle.is_file());
    assert_eq!(v["data"]["backup"]["head_bundle"], true);
    git(&sb.main, &["bundle", "verify", s(&bundle)]);
}

#[test]
fn rm_backup_prunes_only_old_cmw_backups() {
    let sb = Sandbox::new();
    let old = sb.cmw_home.join("backups/main/20200101T000000Z-old");
    let foreign = sb.cmw_home.join("backups/main/not-cmw");
    let bare = sb.cmw_home.join("backups/other/stuff");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    write(
        &old.join("manifest.json"),
        &format!(r#"{{"tool":"cmw","created_unix":{}}}"#, now - 30 * 86_400),
    );
    write(
        &foreign.join("manifest.json"),
        &format!(r#"{{"tool":"other","created_unix":{}}}"#, now - 30 * 86_400),
    );
    write(&bare.join("data.txt"), "x");
    let wt = sb.new_wt("feat/p", "wtp", &[]);
    write(&wt.join("n.txt"), "n");
    let (code, v) = sb.json(&["rm", s(&wt), "--force", "--backup"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["data"]["backups_pruned"][0], s(&old));
    assert!(!old.exists() && foreign.exists() && bare.exists());
    assert!(backup_dir(&v).exists());

    // CMW_BACKUP_DAYS=0 disables pruning.
    let old2 = sb.cmw_home.join("backups/main/20200102T000000Z-old");
    write(
        &old2.join("manifest.json"),
        &format!(r#"{{"tool":"cmw","created_unix":{}}}"#, now - 30 * 86_400),
    );
    let wt2 = sb.new_wt("feat/q", "wtq", &[]);
    let out = sb
        .cmd()
        .env("CMW_BACKUP_DAYS", "0")
        .args(["--json", "rm", s(&wt2), "--force", "--backup"])
        .output()
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        v["data"]["backups_pruned"].as_array().unwrap().is_empty(),
        "{v}"
    );
    assert!(old2.exists());
}

#[test]
fn rm_backup_dir_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let sb = Sandbox::new();
    let wt = backup_fixture(&sb);
    let (_, v) = sb.json(&["rm", s(&wt), "--force", "--backup"]);
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let dir = backup_dir(&v);
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(dir.parent().unwrap()), 0o700);
}

#[test]
fn rm_backup_still_refuses_unsafe_removal_without_force() {
    let sb = Sandbox::new();
    let wt = backup_fixture(&sb);
    let (code, _) = sb.json(&["rm", s(&wt), "--backup"]);
    assert_eq!(code, 3);
    assert!(wt.exists());
    assert!(!sb.cmw_home.join("backups").exists());
}

fn rev(dir: &std::path::Path, r: &str) -> String {
    git(dir, &["rev-parse", r]).trim().to_string()
}

fn detached_wt(sb: &Sandbox, name: &str) -> std::path::PathBuf {
    let wt = sb.wt(name);
    git(&sb.main, &["worktree", "add", "--detach", s(&wt)]);
    wt
}

#[test]
fn rm_backup_bundle_failure_aborts_and_removes_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let sb = Sandbox::new();
    let wt = detached_wt(&sb, "det");
    sb.commit(&wt, "lost.txt", "only here\n", "detached work");
    let real = String::from_utf8(
        std::process::Command::new("which")
            .arg("git")
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let shim = sb.root.join("shim");
    std::fs::create_dir_all(&shim).unwrap();
    let script = format!(
        "#!/bin/sh\nfor a in \"$@\"; do [ \"$a\" = bundle ] && exit 1; done\nexec {} \"$@\"\n",
        real.trim()
    );
    std::fs::write(shim.join("git"), script).unwrap();
    std::fs::set_permissions(shim.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", shim.display(), std::env::var("PATH").unwrap());
    let out = sb
        .cmd()
        .env("PATH", path)
        .args(["--json", "rm", s(&wt), "--force", "--backup"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(wt.join("lost.txt").exists());
    let bucket = sb.cmw_home.join("backups/main");
    assert!(
        !bucket.exists() || std::fs::read_dir(&bucket).unwrap().next().is_none(),
        "partial backup left behind"
    );
}

#[test]
fn rm_backup_bundles_head_when_only_the_deleted_branch_holds_it() {
    let sb = Sandbox::new();
    let wt = sb.new_wt("feat/cp", "wtcp", &[]);
    sb.commit(&wt, "cp.txt", "cp\n", "feature");
    let orig = rev(&wt, "HEAD");
    sb.commit(&sb.main, "other.txt", "o\n", "diverge main");
    git(&sb.main, &["cherry-pick", &orig]);
    assert_ne!(rev(&sb.main, "HEAD"), orig);
    let (code, v) = sb.json(&["rm", s(&wt), "--backup"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["data"]["branch_deleted"], true, "{v}");
    let bundle = backup_dir(&v).join("head.bundle");
    assert!(bundle.is_file());
    let heads = git(&sb.main, &["bundle", "list-heads", s(&bundle)]);
    assert!(heads.contains(&orig), "{heads}");
    assert!(
        git(&sb.main, &["branch", "--list", "feat/cp"])
            .trim()
            .is_empty()
    );
}

#[test]
fn rm_backup_keeps_assume_unchanged_and_skip_worktree_edits() {
    let sb = Sandbox::new();
    sb.commit(&sb.main, "a.txt", "a1\n", "add a");
    sb.commit(&sb.main, "b.txt", "b1\n", "add b");
    let wt = sb.new_wt("feat/fl", "wtfl", &[]);
    git(&wt, &["update-index", "--assume-unchanged", "a.txt"]);
    git(&wt, &["update-index", "--skip-worktree", "b.txt"]);
    write(&wt.join("a.txt"), "a edited\n");
    write(&wt.join("b.txt"), "b edited\n");
    let (code, v) = sb.json(&["rm", s(&wt), "--force", "--backup"]);
    assert_eq!(code, 0, "{v}");
    let dir = backup_dir(&v);
    let read = |f: &str| std::fs::read_to_string(dir.join("files").join(f)).unwrap();
    assert_eq!(read("a.txt"), "a edited\n");
    assert_eq!(read("b.txt"), "b edited\n");
    assert!(
        std::fs::read_to_string(dir.join("manifest.json"))
            .unwrap()
            .contains("\"flagged\"")
    );
}

#[test]
fn rm_backup_refuses_unmerged_index_even_with_force() {
    let sb = Sandbox::new();
    sb.commit(&sb.main, "c.txt", "base\n", "add c");
    let wt = sb.new_wt("feat/conf", "wtconf", &[]);
    sb.commit(&wt, "c.txt", "theirs\n", "theirs");
    sb.commit(&sb.main, "c.txt", "ours\n", "ours");
    let st = std::process::Command::new("git")
        .args(["merge", "main"])
        .current_dir(&wt)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(!st.status.success());
    let (code, v) = sb.json(&["rm", s(&wt), "--force", "--backup"]);
    assert_eq!(code, 3, "{v}");
    assert!(
        v["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("merge --abort")
    );
    assert!(wt.exists());
    assert!(!sb.cmw_home.join("backups").exists());
}

#[test]
fn rm_backup_refuses_staged_embedded_repo() {
    let sb = Sandbox::new();
    let wt = sb.new_wt("feat/emb", "wtemb", &[]);
    let inner = wt.join("inner");
    std::fs::create_dir_all(&inner).unwrap();
    git(&inner, &["init", "-q", "-b", "main"]);
    git(&inner, &["config", "user.name", "T"]);
    git(&inner, &["config", "user.email", "t@e.com"]);
    git(&inner, &["commit", "-q", "--allow-empty", "-m", "i"]);
    git(&wt, &["add", "inner"]);
    let (code, v) = sb.json(&["rm", s(&wt), "--force", "--backup"]);
    assert_eq!(code, 3, "{v}");
    assert!(v["error"]["hint"].as_str().unwrap().contains("--force"));
    assert!(wt.exists());
}

#[test]
fn rm_backup_refuses_destination_inside_the_worktree() {
    let sb = Sandbox::new();
    let wt = sb.new_wt("feat/in", "wtin", &[]);
    let out = sb
        .cmd()
        .env("CMW_HOME", wt.join("sub/.cmwhome"))
        .args(["--json", "rm", s(&wt), "--force", "--backup"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3), "{}", stdout(&out));
    assert!(wt.exists());
    assert!(!wt.join("sub").exists());
}

#[test]
fn rm_backup_prune_never_follows_symlinks() {
    let sb = Sandbox::new();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let ext = sb.root.join("external");
    let victim = ext.join("20200101T000000Z-old");
    write(
        &victim.join("manifest.json"),
        &format!(r#"{{"tool":"cmw","created_unix":{}}}"#, now - 30 * 86_400),
    );
    std::fs::create_dir_all(sb.cmw_home.join("backups")).unwrap();
    std::os::unix::fs::symlink(&ext, sb.cmw_home.join("backups/linked")).unwrap();
    // A backup dir that is itself a symlink, and a manifest that is a symlink.
    let ext2 = sb.root.join("external2/old");
    write(
        &ext2.join("manifest.json"),
        &format!(r#"{{"tool":"cmw","created_unix":{}}}"#, now - 30 * 86_400),
    );
    std::os::unix::fs::symlink(&ext2, sb.cmw_home.join("backups/main-link-target")).ok();
    let real_manifest = sb.root.join("real-manifest.json");
    write(
        &real_manifest,
        &format!(r#"{{"tool":"cmw","created_unix":{}}}"#, now - 30 * 86_400),
    );
    let sneaky = sb.cmw_home.join("backups/main/20200101T000000Z-sneaky");
    std::fs::create_dir_all(&sneaky).unwrap();
    std::os::unix::fs::symlink(&real_manifest, sneaky.join("manifest.json")).unwrap();
    let wt = sb.new_wt("feat/sy", "wtsy", &[]);
    let (code, v) = sb.json(&["rm", s(&wt), "--force", "--backup"]);
    assert_eq!(code, 0, "{v}");
    assert!(victim.exists(), "followed a symlinked repo bucket");
    assert!(ext2.exists());
    assert!(sneaky.exists(), "pruned a backup with a symlinked manifest");
    assert!(v["data"]["backups_pruned"].as_array().unwrap().is_empty());
}

#[test]
fn rm_backup_readme_restores_the_exact_state() {
    let sb = Sandbox::new();
    sb.commit(&sb.main, "a.txt", "a1\n", "add a");
    sb.commit(&sb.main, "b.txt", "b1\n", "add b");
    // Hostile user config: patches and restore must not depend on it.
    git(&sb.main, &["config", "diff.context", "0"]);
    git(&sb.main, &["config", "apply.whitespace", "fix"]);
    let wt = detached_wt(&sb, "rest");
    sb.commit(&wt, "lost.txt", "unpushed\n", "unpushed commit");
    let head = rev(&wt, "HEAD");
    write(&wt.join("a.txt"), "a staged  \n");
    git(&wt, &["add", "a.txt"]);
    write(&wt.join("b.txt"), "b unstaged \t\n");
    write(&wt.join("notes.txt"), "untracked\n");
    write(&wt.join(".env"), "SECRET=restored\n");
    let home = sb.root.join("cmw home with space");
    let out = sb
        .cmd()
        .env("CMW_HOME", &home)
        .args(["--json", "rm", s(&wt), "--force", "--backup"])
        .output()
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(0), "{v}");
    let dir = backup_dir(&v);
    assert!(dir.to_str().unwrap().contains(' '));
    let patch = std::fs::read_to_string(dir.join("staged.patch")).unwrap();
    assert!(
        patch.contains("@@ -1 +1 @@") && patch.contains("a1\n"),
        "{patch}"
    );
    // Drop the only copy of the commit before restoring.
    git(&sb.main, &["reflog", "expire", "--expire=now", "--all"]);
    git(&sb.main, &["gc", "-q", "--prune=now"]);
    assert!(
        !std::process::Command::new("git")
            .args(["cat-file", "-e", &head])
            .current_dir(&sb.main)
            .status()
            .unwrap()
            .success(),
        "commit should be gone before restore"
    );

    let fresh = sb.wt("restored");
    let readme = std::fs::read_to_string(dir.join("README.txt")).unwrap();
    assert!(readme.contains("not a full history"), "{readme}");
    let script: String = readme
        .lines()
        .filter(|l| l.starts_with("  ") && !l.trim_start().starts_with('#'))
        .map(|l| {
            l.replace("<repo>", s(&sb.main))
                .replace("<path>", s(&fresh))
        })
        .collect::<Vec<_>>()
        .join("\n");
    let out = std::process::Command::new("sh")
        .args(["-ec", &script])
        .current_dir(&sb.root)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{script}\nfailed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rd = |f: &str| std::fs::read_to_string(fresh.join(f)).unwrap();
    assert_eq!(rev(&fresh, "HEAD"), head);
    assert_eq!(rd("lost.txt"), "unpushed\n");
    assert_eq!(rd("a.txt"), "a staged  \n");
    assert_eq!(rd("b.txt"), "b unstaged \t\n");
    assert_eq!(rd("notes.txt"), "untracked\n");
    assert_eq!(rd(".env"), "SECRET=restored\n");
    assert!(git(&fresh, &["diff", "--cached", "--name-only"]).contains("a.txt"));
}

#[test]
fn rm_backup_refuses_worktree_that_points_at_another_repo() {
    let sb = Sandbox::new();
    let wt = sb.new_wt("feat/id", "wtid", &[]);
    let other = sb.root.join("other");
    init_repo(&other);
    write(
        &wt.join(".git"),
        &format!("gitdir: {}\n", other.join(".git").display()),
    );
    let (code, v) = sb.json(&["rm", s(&wt), "--force", "--backup"]);
    assert_eq!(code, 3, "{v}");
    assert!(
        v["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("worktree repair"),
        "{v}"
    );
    assert!(wt.exists());
    assert!(!sb.cmw_home.join("backups").exists());
}

fn assert_refused_untouched(sb: &Sandbox, wt: &std::path::Path, v: &serde_json::Value, code: i32) {
    assert_eq!(code, 3, "{v}");
    assert!(wt.exists(), "worktree was removed: {v}");
    assert!(
        !sb.cmw_home.join("backups").exists()
            || std::fs::read_dir(sb.cmw_home.join("backups/main"))
                .map(|mut d| d.next().is_none())
                .unwrap_or(true),
        "a backup was left behind"
    );
}

#[test]
fn rm_backup_refuses_repo_dir_symlinked_into_the_worktree() {
    let sb = Sandbox::new();
    let wt = sb.new_wt("feat/sl", "wtsl", &[]);
    std::fs::create_dir_all(sb.cmw_home.join("backups")).unwrap();
    std::fs::create_dir_all(wt.join("inside")).unwrap();
    std::os::unix::fs::symlink(wt.join("inside"), sb.cmw_home.join("backups/main")).unwrap();
    let (code, v) = sb.json(&["rm", s(&wt), "--force", "--backup"]);
    assert_refused_untouched(&sb, &wt, &v, code);
    assert!(wt.join("inside").read_dir().unwrap().next().is_none());
}

#[test]
fn rm_backup_refuses_destination_inside_derived_data_of_the_worktree() {
    let sb = Sandbox::new();
    let wt = sb.new_wt("feat/dd", "wtdd", &[]);
    let dd = sb.home.join("Library/Developer/Xcode/DerivedData/App-aaa");
    write(
        &dd.join("info.plist"),
        &format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\">\n<dict>\n\t<key>WorkspacePath</key>\n\t<string>{}</string>\n</dict>\n</plist>\n",
            wt.join("ios/App.xcworkspace").display()
        ),
    );
    let out = sb
        .cmd()
        .env("CMW_HOME", dd.join("cmwhome"))
        .args(["--json", "rm", s(&wt), "--force", "--backup"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3), "{}", stdout(&out));
    assert!(wt.exists() && dd.join("info.plist").exists());
    assert!(
        std::fs::read_dir(dd.join("cmwhome/main"))
            .map(|mut d| d.next().is_none())
            .unwrap_or(true)
    );
}

#[test]
fn rm_backup_fails_closed_on_git_listing_warnings() {
    use std::os::unix::fs::PermissionsExt;
    let sb = Sandbox::new();
    let wt = sb.new_wt("feat/perm", "wtperm", &[]);
    write(&wt.join("locked/secret.txt"), "precious\n");
    let locked = wt.join("locked");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let readable = std::fs::read_dir(&locked).is_ok();
    let (code, v) = if readable {
        (0, serde_json::Value::Null)
    } else {
        sb.json(&["rm", s(&wt), "--force", "--backup"])
    };
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    if readable {
        return; // running as root: permissions do not apply
    }
    assert_eq!(code, 1, "{v}");
    assert!(wt.exists());
    assert!(!sb.cmw_home.join("backups").exists());
}

#[test]
fn rm_backup_refuses_when_git_file_points_at_a_sibling_worktree() {
    let sb = Sandbox::new();
    let wt = sb.new_wt("feat/one", "wtone", &[]);
    let sib = sb.new_wt("feat/two", "wttwo", &[]);
    std::fs::copy(sib.join(".git"), wt.join(".git")).unwrap();
    let (code, v) = sb.json(&["rm", s(&wt), "--force", "--backup"]);
    assert_refused_untouched(&sb, &wt, &v, code);
    assert!(
        v["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("worktree repair"),
        "{v}"
    );
}

#[test]
fn rm_backup_accepts_relative_paths_worktree() {
    let sb = Sandbox::new();
    let wt = sb.wt("wtrel");
    git(
        &sb.main,
        &[
            "worktree",
            "add",
            "-q",
            "--relative-paths",
            "-b",
            "feat/rel",
            s(&wt),
        ],
    );
    write(&wt.join("notes.txt"), "local");
    let (code, v) = sb.json(&["rm", s(&wt), "--force", "--backup"]);
    assert_eq!(code, 0, "{v}");
    let dir = std::path::PathBuf::from(v["data"]["backup"]["path"].as_str().unwrap());
    assert_eq!(
        std::fs::read_to_string(dir.join("files/notes.txt")).unwrap(),
        "local"
    );
}

#[test]
fn rm_backup_refuses_gitlink_present_only_in_head() {
    let sb = Sandbox::new();
    let sub = sb.root.join("subrepo");
    init_repo(&sub);
    let wt = sb.new_wt("feat/gl", "wtgl", &[]);
    git(
        &wt,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            s(&sub),
            "vendor/sub",
        ],
    );
    git(&wt, &["commit", "-qm", "add submodule"]);
    git(&wt, &["rm", "-q", "--cached", "vendor/sub"]);
    let (code, v) = sb.json(&["rm", s(&wt), "--force", "--backup"]);
    assert_refused_untouched(&sb, &wt, &v, code);
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("submodule"),
        "{v}"
    );
}

#[test]
fn rm_backup_refuses_assume_unchanged_file_missing_on_disk() {
    let sb = Sandbox::new();
    sb.commit(&sb.main, "a.txt", "a1\n", "add a");
    sb.commit(&sb.main, "b.txt", "b1\n", "add b");
    let wt = sb.new_wt("feat/au", "wtau", &[]);
    git(&wt, &["update-index", "--assume-unchanged", "a.txt"]);
    git(&wt, &["update-index", "--skip-worktree", "b.txt"]);
    std::fs::remove_file(wt.join("a.txt")).unwrap();
    std::fs::remove_file(wt.join("b.txt")).unwrap();
    let (code, v) = sb.json(&["rm", s(&wt), "--force", "--backup"]);
    assert_refused_untouched(&sb, &wt, &v, code);
    assert!(
        v["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("--no-assume-unchanged"),
        "{v}"
    );
    // Skip-worktree alone (sparse checkout) is fine.
    git(&wt, &["update-index", "--no-assume-unchanged", "a.txt"]);
    git(&wt, &["checkout", "--", "a.txt"]);
    let (code, v) = sb.json(&["rm", s(&wt), "--force", "--backup"]);
    assert_eq!(code, 0, "{v}");
}

#[test]
fn plain_rm_json_has_no_backup_keys() {
    let sb = Sandbox::new();
    let wt = sb.new_wt("feat/plain", "wtplain", &[]);
    let (code, v) = sb.json(&["rm", s(&wt), "--force"]);
    assert_eq!(code, 0, "{v}");
    let d = v["data"].as_object().unwrap();
    assert!(
        !d.contains_key("backup") && !d.contains_key("backups_pruned"),
        "{v}"
    );
}

// ---------------------------------------------------------------------------------------------
// rm --backup: Godot / .NET caches, temporary recordings, orphan gitlinks
// ---------------------------------------------------------------------------------------------

fn dropped_paths(v: &serde_json::Value) -> Vec<String> {
    v["data"]["backup"]["dropped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["path"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn rm_backup_drops_godot_dotnet_and_temp_recordings() {
    let sb = Sandbox::new();
    write(
        &sb.main.join(".gitignore"),
        ".godot/\nbin/\nobj/\ne2e-out/\n",
    );
    write(&sb.main.join("game/Game.csproj"), "<Project />\n");
    git(&sb.main, &["add", "."]);
    git(&sb.main, &["commit", "-qm", "godot project"]);
    let wt = sb.new_wt("feat/gd", "wtgd", &[]);
    write(&wt.join("game/.godot/imported/card.ctex"), "cache");
    write(&wt.join("game/bin/Debug/net8.0/Game.dll"), "dll");
    write(&wt.join("game/obj/project.assets.json"), "{}");
    write(&wt.join("game/obj/Debug/net8.0/Game.dll"), "dll");
    // No project file next to it: an ignored bin/ of scripts is local work.
    write(&wt.join("scripts/bin/deploy.sh"), "echo hi\n");
    write(&wt.join("e2e-out/demo/.movie-tmp.avi"), "frames");
    write(&wt.join("e2e-out/demo/01-shot.png"), "png");
    write(&wt.join("e2e-out/demo/showcase.mp4"), "final");

    let (code, v) = sb.json(&["rm", s(&wt), "--backup", "--dry-run"]);
    assert_eq!(code, 0, "{v}");
    let dropped = dropped_paths(&v);
    for p in [
        "game/.godot",
        "game/bin",
        "game/obj",
        "e2e-out/demo/.movie-tmp.avi",
    ] {
        assert!(dropped.iter().any(|d| d == p), "{p} not in {dropped:?}");
    }
    assert!(
        !dropped.iter().any(|d| d.starts_with("scripts")),
        "{dropped:?}"
    );

    let (code, v) = sb.json(&["rm", s(&wt), "--backup"]);
    assert_eq!(code, 0, "{v}");
    assert!(!wt.exists());
    let files = backup_dir(&v).join("files");
    for f in [
        "scripts/bin/deploy.sh",
        "e2e-out/demo/01-shot.png",
        "e2e-out/demo/showcase.mp4",
    ] {
        assert!(files.join(f).is_file(), "{f} missing from backup");
    }
    for f in [
        "game/.godot",
        "game/bin",
        "game/obj",
        "e2e-out/demo/.movie-tmp.avi",
    ] {
        assert!(!files.join(f).exists(), "{f} was backed up");
    }
}

/// A gitlink committed without a `.gitmodules` entry, as `git add` of a nested repo leaves it.
fn commit_orphan_gitlink(sb: &Sandbox) {
    let sub = sb.root.join("subrepo");
    init_repo(&sub);
    let sha = git(&sub, &["rev-parse", "HEAD"]).trim().to_string();
    git(
        &sb.main,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{sha},sites/growth"),
        ],
    );
    git(&sb.main, &["commit", "-qm", "orphan gitlink"]);
}

#[test]
fn rm_backup_allows_uninitialized_gitlink_without_gitmodules() {
    let sb = Sandbox::new();
    commit_orphan_gitlink(&sb);
    let wt = sb.new_wt("feat/og", "wtog", &[]);
    assert!(git(&wt, &["ls-files", "-s"]).contains("160000"));
    let (code, v) = sb.json(&["ls"]);
    assert_eq!(code, 0, "{v}");
    let (code, v) = sb.json(&["rm", s(&wt), "--keep-branch", "--backup"]);
    assert_eq!(code, 0, "{v}");
    assert!(!wt.exists());
}

#[test]
fn rm_backup_refuses_populated_gitlink_without_gitmodules() {
    let sb = Sandbox::new();
    commit_orphan_gitlink(&sb);
    let wt = sb.new_wt("feat/op", "wtop", &[]);
    write(&wt.join("sites/growth/index.html"), "local");
    let (code, v) = sb.json(&["rm", s(&wt), "--force", "--backup"]);
    assert_refused_untouched(&sb, &wt, &v, code);
    let msg = v["error"]["message"].as_str().unwrap();
    assert!(msg.contains("sites/growth"), "{msg}");
}

#[test]
fn rm_backup_refuses_deinitialized_submodule_repo() {
    let sb = Sandbox::new();
    let sub = sb.root.join("subrepo");
    init_repo(&sub);
    let wt = sb.new_wt("feat/di", "wtdi", &[]);
    git(
        &wt,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            s(&sub),
            "vendor/sub",
        ],
    );
    git(&wt, &["commit", "-qm", "add submodule"]);
    // Deinit empties the checkout but keeps the repo (and its commits) in the git dir.
    git(&wt, &["submodule", "deinit", "-q", "-f", "vendor/sub"]);
    assert_eq!(std::fs::read_dir(wt.join("vendor/sub")).unwrap().count(), 0);
    let (code, v) = sb.json(&["rm", s(&wt), "--force", "--backup"]);
    assert_refused_untouched(&sb, &wt, &v, code);
    let msg = v["error"]["message"].as_str().unwrap();
    assert!(msg.contains("submodule repositories"), "{msg}");
}

fn admin_dir(wt: &std::path::Path) -> std::path::PathBuf {
    std::path::PathBuf::from(git(wt, &["rev-parse", "--path-format=absolute", "--git-dir"]).trim())
}

#[test]
fn missing_checkout_with_submodule_repos_is_kept() {
    let sb = Sandbox::new();
    let wt = sb.new_wt("feat/gone", "wtgone", &[]);
    let admin = admin_dir(&wt);
    write(
        &admin.join("modules/vendor/sub/HEAD"),
        "ref: refs/heads/main\n",
    );
    std::fs::remove_dir_all(&wt).unwrap();

    let (code, v) = sb.json(&["gc"]);
    assert_eq!(code, 0, "{v}");
    assert!(v["data"]["pruned"].as_array().unwrap().is_empty(), "{v}");
    assert!(v.to_string().contains("submodule repositories"), "{v}");

    let (code, v) = sb.json(&["rm", "wtgone", "--force", "--backup", "--dry-run"]);
    assert_eq!(code, 3, "{v}");
    assert!(admin.join("modules/vendor/sub/HEAD").exists());
}

#[test]
fn empty_submodule_namespace_dirs_do_not_block() {
    let sb = Sandbox::new();
    let wt = sb.new_wt("feat/ns", "wtns", &[]);
    std::fs::create_dir_all(admin_dir(&wt).join("modules/tools/nested")).unwrap();
    let (code, v) = sb.json(&["rm", s(&wt), "--keep-branch", "--backup"]);
    assert_eq!(code, 0, "{v}");
    assert!(!wt.exists());
}
