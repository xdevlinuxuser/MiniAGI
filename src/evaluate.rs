//! Autonomous evaluation: honest, repeatable self-checks.
//!
//! These checks exercise the real stores and tools rather than asserting that
//! features exist. Everything runs in throwaway directories, so an evaluation
//! never pollutes the user's memory, plans, or skills. Results are printed and
//! appended to `logs/evaluations.jsonl`.

use serde::Serialize;
use std::fs;
use std::path::PathBuf;

use crate::app::App;
use crate::lessons::LessonStore;
use crate::memory::MemoryStore;
use crate::plan::PlanStore;
use crate::session::Message;
use crate::skills::SkillStore;
use crate::triggers::TriggerQueue;
use crate::utils::{append_jsonl, now_iso, truncate};
use crate::world::WorldSnapshot;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Check {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct EvalReport {
    pub ts: String,
    pub checks: Vec<Check>,
}

impl EvalReport {
    pub fn passed(&self) -> usize {
        self.checks.iter().filter(|check| check.ok).count()
    }

    pub fn failed(&self) -> usize {
        self.checks.len().saturating_sub(self.passed())
    }

    pub fn ok(&self) -> bool {
        self.failed() == 0
    }

    pub fn summary(&self) -> String {
        let mut out = format!(
            "Self-evaluation: {}/{} checks passed.",
            self.passed(),
            self.checks.len()
        );
        for check in &self.checks {
            out.push_str(&format!(
                "\n  [{}] {} — {}",
                if check.ok { "ok" } else { "fail" },
                check.name,
                check.detail
            ));
        }
        out
    }
}

pub fn run(app: &App, ping: bool, check_filter: &[&str]) -> EvalReport {
    let mut checks = vec![
        check_tools(app),
        check_world(app),
        check_memory(),
        check_plans(),
        check_skills(),
        check_lessons(),
        check_triggers(),
        check_provider(app),
        check_permissions(app),
        check_memory_state(app),
        check_skill_health(app),
        check_plan_integrity(app),
    ];
    if ping {
        checks.push(check_ping(app));
    }
    let checks = apply_check_filter(checks, check_filter);
    let report = EvalReport {
        ts: now_iso(),
        checks,
    };
    let _ = append_jsonl(&app.home.join("logs").join("evaluations.jsonl"), &report);
    report
}

/// Return the canonical self-check names in run order (12 base + `ping` when
/// `ping` is true). Matches the names produced by `run()`.
pub fn check_names(ping: bool) -> Vec<&'static str> {
    let mut names = vec![
        "tools",
        "world-model",
        "memory",
        "plans",
        "skills",
        "lessons",
        "triggers",
        "provider",
        "permissions",
        "memory-state",
        "skill-health",
        "plan-integrity",
    ];
    if ping {
        names.push("ping");
    }
    names
}

/// Keep only the named check, or every check when `filter` is `None`.
/// A name that matches nothing yields one failing check so the caller exits non-zero.
pub fn apply_check_filter(checks: Vec<Check>, filters: &[&str]) -> Vec<Check> {
    if filters.is_empty() {
        return checks;
    }
    let names: std::collections::HashSet<String> = checks.iter().map(|c| c.name.clone()).collect();
    let matched: Vec<Check> = checks
        .into_iter()
        .filter(|check| filters.iter().any(|f| *f == check.name))
        .collect();
    // Synthetic failing checks for any filter name that matches nothing.
    let mut out = matched;
    for f in filters {
        if !names.contains(*f) {
            out.push(Check {
                name: (*f).to_string(),
                ok: false,
                detail: format!("no check named '{}'", f),
            });
        }
    }
    if out.is_empty() {
        // shouldn't happen, but keep non-empty failure
        out.push(Check {
            name: filters.join(", "),
            ok: false,
            detail: format!("no check named '{}'", filters[0]),
        });
    }
    out
}

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "miniagi-eval-{label}-{}",
        crate::utils::random_u32()
    ));
    let _ = fs::create_dir_all(&dir);
    dir
}

fn check_tools(app: &App) -> Check {
    const REQUIRED: &[&str] = &[
        "bash",
        "read",
        "write",
        "edit",
        "list",
        "glob",
        "grep",
        "webfetch",
        "websearch",
        "screenshot",
        "computer",
        "task",
        "time",
        "todo",
        "remember",
        "recall",
        "forget",
        "plan",
        "schedule",
        "world",
        "capability",
        "connector",
        "skill",
        "learn",
        "goal",
        "tool",
        "lesson",
        "json",
        "text",
        "regex",
        "diff",
        "hash",
        "encode",
        "math",
        "random",
        "process",
        "kill",
        "network",
        "package",
        "archive",
        "clipboard",
        "notify",
        "open",
        "wait",
        "git",
        "document",
        "http",
        "download",
    ];
    let missing: Vec<&str> = REQUIRED
        .iter()
        .copied()
        .filter(|name| app.tools.get(name).is_none())
        .collect();
    Check {
        name: "tools".to_string(),
        ok: missing.is_empty(),
        detail: if missing.is_empty() {
            format!("all {} required tools registered", REQUIRED.len())
        } else {
            format!("missing tools: {}", missing.join(", "))
        },
    }
}

fn check_world(app: &App) -> Check {
    let cwd = app.cwd();
    let snapshot = WorldSnapshot::capture(&app.home, &cwd);
    let mut problems = Vec::new();
    if snapshot.os.trim().is_empty() {
        problems.push("no OS detected");
    }
    if snapshot.cwd != cwd.display().to_string() {
        problems.push("cwd mismatch");
    }
    if snapshot.host.trim().is_empty() || snapshot.host == "unknown" {
        problems.push("hostname unknown");
    }
    Check {
        name: "world-model".to_string(),
        ok: problems.is_empty(),
        detail: if problems.is_empty() {
            format!(
                "{} · {} disks · {} processes · {} services",
                snapshot.host,
                snapshot.disks.len(),
                snapshot.processes.len(),
                snapshot.services.len()
            )
        } else {
            problems.join(", ")
        },
    }
}

fn check_memory() -> Check {
    let dir = temp_dir("memory");
    let store = MemoryStore::new(&dir);
    let mut problems: Vec<String> = Vec::new();
    match store.add_typed(
        "evaluation builds with cargo",
        vec!["eval".to_string()],
        3,
        "eval",
        "semantic",
    ) {
        Ok(_) => {}
        Err(error) => problems.push(format!("add failed: {error}")),
    }
    // Same fact again must merge, not duplicate.
    let _ = store.add_typed(
        "evaluation builds with cargo",
        vec!["eval".to_string()],
        4,
        "eval",
        "semantic",
    );
    let _ = store.add_typed(
        "when a test fails read the first error",
        vec![],
        5,
        "eval",
        "reflective",
    );
    if store.count() != 2 {
        problems.push(format!(
            "expected 2 memories after dedupe, found {}",
            store.count()
        ));
    }
    let kinds = vec!["reflective".to_string()];
    let recalled = store.recall_filtered("test error", 5, Some(&kinds));
    if recalled.len() != 1 {
        problems.push(format!("layer filter returned {} results", recalled.len()));
    }
    match store.consolidate() {
        Ok(report) if report.merged == 0 => {}
        Ok(report) => problems.push(format!("unexpected {} merges", report.merged)),
        Err(error) => problems.push(format!("consolidate failed: {error}")),
    }
    let stats = store.stats();
    let _ = fs::remove_dir_all(&dir);
    Check {
        name: "memory".to_string(),
        ok: problems.is_empty(),
        detail: if problems.is_empty() {
            format!("{} layers · {} entries", stats.by_kind.len(), stats.total)
        } else {
            problems.join("; ")
        },
    }
}

fn check_plans() -> Check {
    let dir = temp_dir("plans");
    let store = PlanStore::new(&dir);
    let mut problems: Vec<String> = Vec::new();
    let plan = match store.create(
        "evaluation plan",
        vec!["one".to_string(), "two".to_string()],
    ) {
        Ok(plan) => plan,
        Err(error) => {
            let _ = fs::remove_dir_all(&dir);
            return Check {
                name: "plans".to_string(),
                ok: false,
                detail: format!("create failed: {error}"),
            };
        }
    };
    if store
        .update_step(&plan.id, 1, "in_progress", None, None)
        .ok()
        .flatten()
        .is_none()
    {
        problems.push("could not update step".to_string());
    }
    match store.next_action() {
        Some((_, index, step)) if index == 1 && step.status == "in_progress" => {}
        other => problems.push(format!("unexpected next action: {other:?}")),
    }
    let _ = store.set_status(&plan.id, "done");
    if !store.open().is_empty() {
        problems.push("completed plan still open".to_string());
    }
    // A new store must see the persisted state.
    let reloaded = PlanStore::new(&dir);
    if reloaded.list().len() != 1 {
        problems.push("plan did not persist".to_string());
    }
    let _ = fs::remove_dir_all(&dir);
    Check {
        name: "plans".to_string(),
        ok: problems.is_empty(),
        detail: if problems.is_empty() {
            "create, resume, persist, and close all work".to_string()
        } else {
            problems.join("; ")
        },
    }
}

fn check_lessons() -> Check {
    let dir = temp_dir("lessons");
    let store = LessonStore::new(&dir);
    let mut problems: Vec<String> = Vec::new();
    match store.add(
        "Evaluation lessons round-trip",
        "A lesson written by the evaluator must persist and be found by search.",
        "procedure",
        vec!["eval".to_string()],
        3,
        "eval",
    ) {
        Ok((_, true)) => {}
        Ok((_, false)) => problems.push("first add reported as merge".to_string()),
        Err(error) => problems.push(format!("add failed: {error}")),
    }
    match store.add(
        "Evaluation lessons round-trip",
        "A lesson written by the evaluator must persist and be found by search, twice.",
        "procedure",
        vec!["eval".to_string()],
        5,
        "eval",
    ) {
        Ok((lesson, false)) if lesson.seen == 2 => {}
        Ok((lesson, merged)) => {
            problems.push(format!("second add seen={} merged={merged}", lesson.seen))
        }
        Err(error) => problems.push(format!("merge failed: {error}")),
    }
    let reloaded = LessonStore::new(&dir);
    if reloaded.count() != 1 {
        problems.push(format!("expected 1 lesson, found {}", reloaded.count()));
    }
    if reloaded.search("persist search", 5).is_empty() {
        problems.push("search found nothing".to_string());
    }
    if !reloaded.dir().join("LESSONS.md").exists() {
        problems.push("digest missing".to_string());
    }
    let _ = fs::remove_dir_all(&dir);
    Check {
        name: "lessons".to_string(),
        ok: problems.is_empty(),
        detail: if problems.is_empty() {
            "record, merge, reload, search, and digest all work".to_string()
        } else {
            problems.join("; ")
        },
    }
}

fn check_skills() -> Check {
    let dir = temp_dir("skills");
    let store = SkillStore::new(&dir);
    let mut problems: Vec<String> = Vec::new();
    if store
        .create("eval-skill", "used by self-evaluation", "step one", false)
        .is_err()
    {
        problems.push("create failed".to_string());
    }
    if store
        .create(
            "eval-skill",
            "used by self-evaluation",
            "step one\nstep two",
            true,
        )
        .is_err()
    {
        problems.push("overwrite failed".to_string());
    }
    let skill = store.get("eval-skill");
    match &skill {
        Some(skill) if skill.version == 2 => {}
        Some(skill) => problems.push(format!("version is {}", skill.version)),
        None => problems.push("skill missing after create".to_string()),
    }
    if store.history("eval-skill").len() != 1 {
        problems.push("previous version was not archived".to_string());
    }
    store.record_outcome("eval-skill", true, "ok");
    let stats = store.record_outcome("eval-skill", false, "fail");
    match stats {
        Some(stats) if stats.runs == 2 && stats.successes == 1 && stats.failures == 1 => {}
        Some(stats) => problems.push(format!("unexpected stats: {stats:?}")),
        None => problems.push("outcome was not recorded".to_string()),
    }
    let _ = fs::remove_dir_all(&dir);
    Check {
        name: "skills".to_string(),
        ok: problems.is_empty(),
        detail: if problems.is_empty() {
            "versioning, archive, and reliability tracking work".to_string()
        } else {
            problems.join("; ")
        },
    }
}

fn check_triggers() -> Check {
    let dir = temp_dir("triggers");
    let queue = TriggerQueue::new(&dir);
    let mut problems: Vec<String> = Vec::new();
    match queue.add("evaluation follow-up", "eval", None) {
        Ok(trigger) => {
            if !trigger.is_due() {
                problems.push("immediate trigger was not due".to_string());
            }
            if !queue.complete(&trigger.id).unwrap_or(false) {
                problems.push("due trigger could not be completed".to_string());
            }
        }
        Err(error) => problems.push(format!("add failed: {error}")),
    }
    match queue.add_delay("future follow-up", "eval", 3600) {
        Ok(trigger) => {
            if trigger.is_due() {
                problems.push("delayed trigger was immediately due".to_string());
            }
            let _ = queue.cancel(&trigger.id);
        }
        Err(error) => problems.push(format!("delayed add failed: {error}")),
    }
    if !queue.list().is_empty() {
        problems.push("completed trigger was not removed".to_string());
    }
    let _ = fs::remove_dir_all(&dir);
    Check {
        name: "triggers".to_string(),
        ok: problems.is_empty(),
        detail: if problems.is_empty() {
            "schedule, due-time, and completion work".to_string()
        } else {
            problems.join("; ")
        },
    }
}

fn check_provider(app: &App) -> Check {
    let label = app.provider_label();
    let model = app.model();
    if app.provider_name() == "mock" {
        return Check {
            name: "provider".to_string(),
            ok: true,
            detail: "offline checks only — no model provider configured".to_string(),
        };
    }
    Check {
        name: "provider".to_string(),
        ok: !label.trim().is_empty() && !model.trim().is_empty(),
        detail: format!("{label} / {model}"),
    }
}

fn check_permissions(app: &App) -> Check {
    let mode = app.permission_mode();
    let ok = matches!(mode.as_str(), "full" | "ask" | "readonly");
    Check {
        name: "permissions".to_string(),
        ok,
        detail: format!("mode {mode}"),
    }
}

fn check_memory_state(app: &App) -> Check {
    let stats = app.memory.stats();
    let kinds: Vec<String> = stats
        .by_kind
        .iter()
        .map(|(kind, count)| format!("{kind}:{count}"))
        .collect();
    Check {
        name: "memory-state".to_string(),
        ok: true,
        detail: format!(
            "{} memories ({}) · avg importance {:.1} · {} reinforced",
            stats.total,
            if kinds.is_empty() {
                "no layers yet".to_string()
            } else {
                kinds.join(", ")
            },
            stats.average_importance,
            stats.reinforced
        ),
    }
}

fn check_skill_health(app: &App) -> Check {
    let mut low: Vec<String> = Vec::new();
    let mut untested = 0usize;
    for skill in app.skills.list() {
        match skill.stats.reliability() {
            Some(rate) if skill.stats.runs >= 3 && rate < 0.5 => {
                low.push(format!("{} ({:.0}%)", skill.name, rate * 100.0));
            }
            None => untested += 1,
            _ => {}
        }
    }
    Check {
        name: "skill-health".to_string(),
        ok: low.is_empty(),
        detail: if low.is_empty() {
            format!("no unreliable skills · {untested} untested")
        } else {
            format!("low reliability: {}", low.join(", "))
        },
    }
}

fn check_plan_integrity(app: &App) -> Check {
    let stale: Vec<String> = app
        .plans
        .open()
        .into_iter()
        .filter(|plan| !plan.steps.is_empty())
        .filter(|plan| plan.done_steps() == plan.steps.len())
        .map(|plan| plan.id)
        .collect();
    Check {
        name: "plan-integrity".to_string(),
        ok: stale.is_empty(),
        detail: if stale.is_empty() {
            "no finished-but-open plans".to_string()
        } else {
            format!("finished but still open: {}", stale.join(", "))
        },
    }
}

fn check_ping(app: &App) -> Check {
    let result = app
        .provider_arc()
        .complete(
            "You are a health check. Reply with exactly OK.",
            &[Message::user("Reply with OK.")],
            &[],
            Some(8),
        )
        .map(|response| truncate(response.text.trim(), 80))
        .map(|text| format!("model replied: {text}"));
    Check {
        name: "ping".to_string(),
        ok: result.is_ok(),
        detail: result.unwrap_or_else(|error| format!("request failed: {error:#}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolated_checks_pass() {
        for check in [
            check_memory(),
            check_plans(),
            check_skills(),
            check_triggers(),
        ] {
            assert!(check.ok, "{} failed: {}", check.name, check.detail);
        }
    }

    #[test]
    fn report_counts_results() {
        let report = EvalReport {
            ts: now_iso(),
            checks: vec![
                Check {
                    name: "a".to_string(),
                    ok: true,
                    detail: String::new(),
                },
                Check {
                    name: "b".to_string(),
                    ok: false,
                    detail: String::new(),
                },
            ],
        };
        assert_eq!(report.passed(), 1);
        assert_eq!(report.failed(), 1);
        assert!(!report.ok());
        assert!(report.summary().contains("1/2"));
    }

    #[test]
    fn temp_dirs_are_isolated() {
        let a = temp_dir("a");
        let b = temp_dir("a");
        assert_ne!(a, b);
        let _ = fs::remove_dir_all(a);
        let _ = fs::remove_dir_all(b);
    }

    fn sample_checks() -> Vec<Check> {
        vec![
            Check {
                name: "tools".to_string(),
                ok: true,
                detail: "ok".to_string(),
            },
            Check {
                name: "memory".to_string(),
                ok: false,
                detail: "bad".to_string(),
            },
            Check {
                name: "plans".to_string(),
                ok: true,
                detail: "ok".to_string(),
            },
        ]
    }

    #[test]
    fn check_filter_returns_all_when_empty() {
        let checks = sample_checks();
        let filtered = apply_check_filter(checks.clone(), &[]);
        assert_eq!(filtered, checks);
        assert_eq!(filtered.len(), 3);
    }

    #[test]
    fn check_filter_keeps_matching_subset() {
        let filtered = apply_check_filter(sample_checks(), &["memory", "plans"]);
        assert_eq!(filtered.len(), 2);
        assert!(!filtered[0].ok);
        assert_eq!(filtered[0].detail, "bad");
    }

    #[test]
    fn check_filter_no_match_yields_failing_synthetic() {
        let filtered = apply_check_filter(sample_checks(), &["nosuch"]);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].name, "nosuch");
        assert!(!filtered[0].ok);
        assert!(filtered[0].detail.contains("no check named"));
    }

    #[test]
    fn check_names_returns_canonical_names() {
        let base = check_names(false);
        assert_eq!(base.len(), 12);
        assert_eq!(
            base,
            vec![
                "tools",
                "world-model",
                "memory",
                "plans",
                "skills",
                "lessons",
                "triggers",
                "provider",
                "permissions",
                "memory-state",
                "skill-health",
                "plan-integrity",
            ]
        );
        let with_ping = check_names(true);
        assert_eq!(with_ping.len(), 13);
        assert!(with_ping.contains(&"ping"));
        assert_eq!(*with_ping.last().unwrap(), "ping");
    }
}
