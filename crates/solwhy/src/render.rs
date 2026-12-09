//! Human and Markdown renderings of a report.

use std::fmt::Write;

use owo_colors::OwoColorize;
use solwhy_core::logs::Outcome;
use solwhy_core::report::{Confidence, Report, Status, TraceNode, short};
use solwhy_core::resim::Resim;

struct Paint(bool);

impl Paint {
    fn red(&self, s: &str) -> String {
        if self.0 {
            s.red().bold().to_string()
        } else {
            s.to_string()
        }
    }
    fn green(&self, s: &str) -> String {
        if self.0 {
            s.green().bold().to_string()
        } else {
            s.to_string()
        }
    }
    fn dim(&self, s: &str) -> String {
        if self.0 {
            s.dimmed().to_string()
        } else {
            s.to_string()
        }
    }
    fn bold(&self, s: &str) -> String {
        if self.0 {
            s.bold().to_string()
        } else {
            s.to_string()
        }
    }
    fn yellow(&self, s: &str) -> String {
        if self.0 {
            s.yellow().to_string()
        } else {
            s.to_string()
        }
    }
}

fn group(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn sol(l: i128) -> String {
    format!("{:+.9} SOL", l as f64 / 1e9)
}

fn node_name(n: &TraceNode) -> String {
    n.program
        .name
        .clone()
        .unwrap_or_else(|| short(&n.program.id))
}

/// Frames worth showing: all top-level frames, plus every frame inside the failing instruction.
fn visible_trace(r: &Report, full: bool) -> Vec<&TraceNode> {
    let failing_ix = r.failure.as_ref().and_then(|f| f.instruction_index);
    let mut v: Vec<&TraceNode> = r
        .trace
        .iter()
        .filter(|n| full || n.depth == 1 || Some(n.instruction) == failing_ix)
        .collect();
    if !full && v.len() > 40 {
        // Keep the origin and its neighbourhood.
        let pos = v.iter().position(|n| n.origin).unwrap_or(0);
        let lo = pos.saturating_sub(20);
        v = v[lo..(lo + 40).min(v.len())].to_vec();
    }
    v
}

pub fn human(r: &Report, resim: Option<&Resim>, color: bool, full: bool) -> String {
    let p = Paint(color);
    let mut s = String::new();
    let id = match (&r.signature, r.simulated) {
        (Some(sig), _) => short(sig),
        (None, true) => "simulation".into(),
        _ => String::new(),
    };
    let mut meta = vec![id];
    if let Some(slot) = r.slot {
        meta.push(format!("slot {slot}"));
    }
    if let Some(v) = &r.version {
        meta.push(if v == "legacy" {
            "legacy".into()
        } else {
            format!("v{v}")
        });
    }

    match (&r.status, &r.failure) {
        (Status::Success, _) => {
            let _ = writeln!(
                s,
                "{}  {}",
                p.green("✓ SUCCEEDED"),
                p.dim(&meta.join(" · "))
            );
        }
        (Status::Failed, Some(f)) => {
            let conf = match f.confidence {
                Confidence::High => "",
                Confidence::Medium => " (medium confidence)",
                Confidence::Low => " (low confidence)",
            };
            let _ = writeln!(
                s,
                "{}  {}{}",
                p.red(&format!("✗ {}", f.title.to_uppercase())),
                p.dim(&meta.join(" · ")),
                p.yellow(conf)
            );
            let _ = writeln!(s);
            let _ = writeln!(s, "  {}", f.summary);
            if let Some(by) = &f.error.decoded_by {
                let _ = writeln!(
                    s,
                    "  {}",
                    p.dim(&format!("class: {} · decoded by {by}", f.class.as_str()))
                );
            } else {
                let _ = writeln!(s, "  {}", p.dim(&format!("class: {}", f.class.as_str())));
            }
            let _ = writeln!(s);
            let _ = writeln!(s, "  {}", p.bold("Fix"));
            for line in wrap(&f.fix, 88) {
                let _ = writeln!(s, "  {line}");
            }
            if !f.program_logs.is_empty() {
                let _ = writeln!(s);
                let _ = writeln!(s, "  {}", p.bold("Last program logs"));
                for l in &f.program_logs {
                    let _ = writeln!(s, "  {}", p.dim(&truncate(&clean(l), 110)));
                }
            }
        }
        (Status::Failed, None) => {
            let _ = writeln!(s, "{}", p.red("✗ FAILED"));
        }
    }

    if !r.trace.is_empty() {
        let _ = writeln!(s);
        let _ = writeln!(s, "  {}", p.bold("Call trace"));
        let shown = visible_trace(r, full);
        for n in &shown {
            let indent = "  ".repeat(n.depth.saturating_sub(1) as usize);
            let marker = if n.depth == 1 {
                format!("#{:<2}", n.instruction)
            } else {
                "└─".to_string()
            };
            let cu = n
                .consumed
                .map(|c| format!("{} CU", group(c)))
                .unwrap_or_default();
            let (status, painted) = match &n.outcome {
                Outcome::Success => ("ok", false),
                Outcome::Failed(_) => ("failed", true),
                Outcome::Incomplete => ("…", false),
            };
            let label = format!("{indent}{marker} {}", node_name(n));
            let tail = if n.origin {
                format!("{status}  ← origin")
            } else {
                status.to_string()
            };
            let tail = if painted { p.red(&tail) } else { p.dim(&tail) };
            let _ = writeln!(s, "  {label:<52} {cu:>12}  {tail}");
        }
        if shown.len() < r.trace.len() {
            let _ = writeln!(
                s,
                "  {}",
                p.dim(&format!(
                    "({} more frames; --full-trace to show)",
                    r.trace.len() - shown.len()
                ))
            );
        }
    }

    let _ = writeln!(s);
    let mut facts = Vec::new();
    if let Some(c) = r.compute.consumed {
        let lim = r
            .compute
            .limit
            .map(|l| format!(" / {}", group(l)))
            .unwrap_or_default();
        let src = match r.compute.limit_source {
            Some(solwhy_core::tx::LimitSource::Default) => " (default)",
            _ => "",
        };
        facts.push(format!("compute {}{lim}{src} CU", group(c)));
    }
    if let Some(fee) = r.fee_lamports {
        facts.push(format!("fee {:.6} SOL", fee as f64 / 1e9));
    }
    if !facts.is_empty() {
        let _ = writeln!(s, "  {}", p.dim(&facts.join(" · ")));
    }
    let payer: Vec<_> = r.sol_changes.iter().filter(|c| c.fee_payer).collect();
    for c in payer {
        let _ = writeln!(
            s,
            "  {}",
            p.dim(&format!(
                "fee payer {} {}",
                short(&c.account),
                sol(c.delta_lamports)
            ))
        );
    }
    for t in r.token_changes.iter().take(6) {
        let _ = writeln!(
            s,
            "  {}",
            p.dim(&format!(
                "token {} ({}) {}",
                short(&t.account),
                short(&t.mint),
                t.delta
            ))
        );
    }

    if let Some(rs) = resim {
        let _ = writeln!(s);
        let _ = writeln!(
            s,
            "  {}",
            p.bold("Re-simulation (current state, fresh blockhash)")
        );
        let st = |x: &Status| {
            if *x == Status::Success {
                p.green("succeeds")
            } else {
                p.red("fails")
            }
        };
        let _ = writeln!(
            s,
            "  as-is: {}{}",
            st(&rs.as_is.status),
            rs.as_is
                .summary
                .as_ref()
                .map(|x| format!(": {x}"))
                .unwrap_or_default()
        );
        if let Some(r2) = &rs.raised_cu {
            let _ = writeln!(
                s,
                "  with 1,400,000 CU: {}{}{}",
                st(&r2.status),
                r2.consumed
                    .map(|c| format!(", used {} CU", group(c)))
                    .unwrap_or_default(),
                match (&r2.status, &r2.summary) {
                    (Status::Failed, Some(x)) => format!(" (then: {x})"),
                    _ => String::new(),
                }
            );
        }
        if let Some(l) = rs.suggested_cu_limit {
            let _ = writeln!(
                s,
                "  {}",
                p.green(&format!(
                    "set the compute-unit limit to {}{}",
                    group(l),
                    if r.version.as_deref() == Some("1") {
                        " (v1 transaction config)"
                    } else {
                        " (SetComputeUnitLimit)"
                    }
                ))
            );
        }
        for n in &rs.notes {
            let _ = writeln!(s, "  {}", p.dim(n));
        }
    }

    for n in &r.notes {
        let _ = writeln!(s, "  {}", p.yellow(&format!("note: {n}")));
    }
    s
}

pub fn markdown(r: &Report, resim: Option<&Resim>) -> String {
    let mut s = String::new();
    match &r.failure {
        None => {
            let _ = writeln!(s, "**Transaction succeeded.**");
        }
        Some(f) => {
            let _ = writeln!(s, "### ✗ {} (`{}`)", f.title, f.class.as_str());
            let _ = writeln!(s);
            let _ = writeln!(s, "{}", f.summary);
            let _ = writeln!(s);
            let _ = writeln!(s, "**Fix:** {}", f.fix);
            if !f.program_logs.is_empty() {
                let _ = writeln!(s);
                // Indented code block: no fence for a hostile log line to close.
                for l in &f.program_logs {
                    let _ = writeln!(s, "    {}", clean(l));
                }
            }
        }
    }
    let _ = writeln!(s);
    if let Some(sig) = &r.signature {
        let _ = writeln!(s, "- signature: `{sig}`");
    }
    if let Some(slot) = r.slot {
        let _ = writeln!(s, "- slot: {slot}");
    }
    if let (Some(c), Some(l)) = (r.compute.consumed, r.compute.limit) {
        let _ = writeln!(s, "- compute: {} / {} CU", group(c), group(l));
    }
    if let Some(f) = &r.failure {
        if let Some(by) = &f.error.decoded_by {
            let _ = writeln!(s, "- decoded by: {by}");
        }
    }
    if let Some(rs) = resim {
        let _ = writeln!(s, "- re-simulation as-is: {:?}", rs.as_is.status);
        if let Some(r2) = &rs.raised_cu {
            let _ = writeln!(
                s,
                "- with 1,400,000 CU: {:?}{}",
                r2.status,
                r2.consumed
                    .map(|c| format!(", used {} CU", group(c)))
                    .unwrap_or_default()
            );
        }
        if let Some(l) = rs.suggested_cu_limit {
            let _ = writeln!(s, "- suggested compute-unit limit: {}", group(l));
        }
    }
    for n in &r.notes {
        let _ = writeln!(s, "- note: {n}");
    }
    let _ = writeln!(s);
    let _ = writeln!(s, "<sub>explained by solwhy</sub>");
    s
}

/// Program logs are untrusted: drop control characters (terminal escape sequences).
pub fn clean(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect()
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    for w in text.split_whitespace() {
        if !cur.is_empty() && cur.len() + 1 + w.len() > width {
            lines.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(w);
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}
