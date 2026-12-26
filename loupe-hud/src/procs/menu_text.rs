//! The words the menu bar menu shows for Claude Code processes, shared by the
//! menu and by `LoupeHUD --process-report`, so the text dump is the menu.
//! Ported from `ProcessMenuText` in
//! helpers/LoupeHUD/Services/ClaudeProcessClassifier.swift.

use super::classifier::{age_string, memory_string, ClassifiedWorker, ClaudeProcessReport, JobRecord, WorkerClass};
use super::last_path_component;

/// A menu item's two lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lines {
    pub top: String,
    pub bottom: String,
}

/// "<project>  ·  <age>" over "<tempo or state> · <detail>  ·  last write <age> ago"
/// (or "no transcript").
pub fn background_job(w: &ClassifiedWorker, now: f64) -> Lines {
    let job = w.job.as_ref();
    let state = [
        job.and_then(|j| j.tempo.clone().or_else(|| Some(j.state.clone()))),
        job.map(|j| j.detail.clone()),
    ]
    .into_iter()
    .flatten()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" · ");
    let activity = job
        .and_then(|j| j.transcript_mtime)
        .map(|m| format!("last write {} ago", age_string(now - m)))
        .unwrap_or_else(|| "no transcript".into());
    Lines {
        top: format!("{}  ·  {}", w.project(), age_string(w.age)),
        bottom: [state, activity].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  ·  "),
    }
}

/// "<project>  ·  ended (<state>) <age> ago" over the detail.
pub fn ended(j: &JobRecord, now: f64) -> Lines {
    let project = j.cwd.as_deref().map(last_path_component).unwrap_or_else(|| j.short.clone());
    let when = j.updated_at.or(j.created_at).map(|d| format!(" {} ago", age_string(now - d))).unwrap_or_default();
    Lines { top: format!("{project}  ·  ended ({}){when}", j.state), bottom: j.detail.clone() }
}

/// "<project>  ·  <age>  ·  <MB or GB>" over "<reason>  ·  Close…".
pub fn orphan(w: &ClassifiedWorker) -> Lines {
    let reason = match &w.cls {
        WorkerClass::Orphan(r) => r.as_str(),
        _ => "",
    };
    Lines {
        top: format!("{}  ·  {}  ·  {}", w.project(), age_string(w.age), memory_string(w.rss_kb)),
        bottom: format!("{reason}  ·  Close…"),
    }
}

/// "Claude Code: <mem> in <n> processes · <a> attached, <b> background[, <s> warm spare]".
pub fn footer(r: &ClaudeProcessReport) -> String {
    let spares = r.warm_spares().len();
    format!(
        "Claude Code: {} in {} processes · {} attached, {} background{}",
        memory_string(r.total_rss_kb),
        r.process_count,
        r.attached().len(),
        r.background_jobs().len(),
        if spares > 0 { format!(", {spares} warm spare") } else { String::new() }
    )
}

/// The menu's process sections as plain text, plus one line per classified
/// worker for diagnosis.
pub fn dump(r: &ClaudeProcessReport, now: f64) -> String {
    let mut out: Vec<String> = Vec::new();
    if !r.background_jobs().is_empty() || !r.recently_ended.is_empty() {
        out.push("Background Jobs".into());
        for w in r.background_jobs() {
            let l = background_job(w, now);
            out.push(format!("  {}", l.top));
            out.push(format!("      {}", l.bottom));
        }
        for j in &r.recently_ended {
            let l = ended(j, now);
            out.push(format!("  (disabled) {}", l.top));
            out.push(format!("      {}", l.bottom));
        }
    }
    let orphans = r.orphans();
    if !orphans.is_empty() {
        out.push(format!("Orphans ({})", orphans.len()));
        for w in orphans {
            let l = orphan(w);
            out.push(format!("  {}", l.top));
            out.push(format!("      {}", l.bottom));
        }
    }
    out.push(footer(r));
    out.push(String::new());
    out.push("-- all classified --".into());
    for w in &r.workers {
        out.push(format!(
            "  {}  {}  short={}  root={} worker={}  age={}  rss={}",
            w.cls.swift_description(),
            w.project(),
            w.short.as_deref().unwrap_or("-"),
            w.root_pid,
            w.worker_pid.map_or("-".to_string(), |p| p.to_string()),
            age_string(w.age),
            memory_string(w.rss_kb)
        ));
    }
    out.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::super::classifier::tests::{Classify, NOW};
    use super::*;

    /// Ported from `testMenuTextDump` in ClaudeProcessClassifierTests.swift.
    #[test]
    fn the_menu_text_dump_lists_the_job_and_the_footer_and_no_orphans() {
        let text = dump(&Classify::default().run(), NOW);
        assert!(
            text.starts_with(
                "Background Jobs\n  usopen-bot  ·  8d 1h\n      idle · Checking the latest tick  ·  last write 26m ago"
            ),
            "{text}"
        );
        assert!(!text.contains("Orphans"));
        assert!(
            text.contains("Claude Code: 1.0 GB in 11 processes · 1 attached, 1 background, 1 warm spare"),
            "{text}"
        );
    }

    #[test]
    fn an_orphan_reads_its_reason_and_close() {
        let r = Classify::default().run();
        let mut w = r.workers[0].clone();
        w.cls = WorkerClass::Orphan("terminal gone".into());
        w.cwd = Some("/Users/u/Projects/x".into());
        w.age = 90.0;
        w.rss_kb = 2048;
        assert_eq!(
            orphan(&w),
            Lines { top: "x  ·  1m  ·  2 MB".into(), bottom: "terminal gone  ·  Close…".into() }
        );
    }
}
