//! Parse Solana runtime log lines into a call tree.
//!
//! The runtime prints a fixed vocabulary: `Program <id> invoke [<depth>]`,
//! `Program <id> consumed <n> of <m> compute units`, `Program <id> success`,
//! `Program <id> failed: <reason>`, plus program-emitted `Program log:` lines.
//! A failure bubbles up through every calling frame, so the *first* `failed`
//! line is where the error originated.

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", content = "reason", rename_all = "snake_case")]
pub enum Outcome {
    Success,
    Failed(String),
    /// No closing line: logs were truncated or the transaction aborted first.
    Incomplete,
}

#[derive(Debug, Clone, Serialize)]
pub struct Frame {
    pub program: String,
    pub depth: u32,
    /// Index of the top-level instruction this frame belongs to.
    pub top_index: usize,
    pub consumed: Option<u64>,
    pub budget: Option<u64>,
    pub outcome: Outcome,
    /// `Program log:` and other non-structural lines emitted inside this frame
    /// (not counting lines emitted by child frames).
    pub logs: Vec<String>,
    pub parent: Option<usize>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Trace {
    pub frames: Vec<Frame>,
    pub truncated: bool,
    /// Frame where the error originated (first `failed` line).
    pub origin: Option<usize>,
    /// Lines that appeared outside any frame.
    pub loose: Vec<String>,
}

impl Trace {
    pub fn parse(lines: &[String]) -> Trace {
        let mut t = Trace::default();
        let mut stack: Vec<usize> = Vec::new();
        let mut top_count: usize = 0;
        let mut failure_seen = false;

        for line in lines {
            if line.starts_with("Log truncated") {
                t.truncated = true;
                continue;
            }
            if let Some((program, rest)) = split_program_line(line) {
                if let Some(depth) = rest
                    .strip_prefix("invoke [")
                    .and_then(|r| r.strip_suffix(']'))
                    .and_then(|d| d.parse::<u32>().ok())
                {
                    if depth == 1 {
                        top_count += 1;
                    }
                    // Anything deeper than the new frame's parent was cut off (lost closing line).
                    stack.truncate(depth.saturating_sub(1) as usize);
                    let idx = t.frames.len();
                    t.frames.push(Frame {
                        program: program.to_string(),
                        depth,
                        top_index: top_count.saturating_sub(1),
                        consumed: None,
                        budget: None,
                        outcome: Outcome::Incomplete,
                        logs: Vec::new(),
                        parent: stack.last().copied(),
                    });
                    stack.push(idx);
                    continue;
                }
                if let Some((used, of)) = parse_consumed(rest) {
                    if let Some(&idx) = stack
                        .iter()
                        .rev()
                        .find(|&&i| t.frames[i].program == program)
                    {
                        t.frames[idx].consumed = Some(used);
                        t.frames[idx].budget = Some(of);
                    }
                    continue;
                }
                if rest == "success" {
                    close(&mut t, &mut stack, program, Outcome::Success);
                    continue;
                }
                if let Some(reason) = rest.strip_prefix("failed: ") {
                    let idx = close(
                        &mut t,
                        &mut stack,
                        program,
                        Outcome::Failed(reason.to_string()),
                    );
                    // Only the first failure is the origin; if it matched no open frame,
                    // the origin is unknown rather than some later re-raise.
                    if !failure_seen {
                        t.origin = idx;
                        failure_seen = true;
                    }
                    continue;
                }
            }
            match stack.last() {
                Some(&idx) => t.frames[idx].logs.push(line.clone()),
                None => t.loose.push(line.clone()),
            }
        }
        t
    }

    /// Program-emitted lines of the origin frame (falls back to the last frame).
    pub fn origin_logs(&self) -> &[String] {
        self.origin
            .map(|i| self.frames[i].logs.as_slice())
            .unwrap_or(&[])
    }

    /// Re-number top-level indices to real instruction indices. Precompiles
    /// (Ed25519, secp256k1, secp256r1) execute without logging `invoke`, so
    /// counting `invoke [1]` lines alone undercounts after them.
    pub fn remap_instructions(&mut self, programs: &[Option<String>]) {
        let logging: Vec<usize> = programs
            .iter()
            .enumerate()
            .filter(|(_, p)| !p.as_deref().is_some_and(is_precompile))
            .map(|(i, _)| i)
            .collect();
        for f in &mut self.frames {
            if let Some(&real) = logging.get(f.top_index) {
                f.top_index = real;
            }
        }
    }

    /// Total CU consumed by top-level frames, when every one reported it.
    pub fn top_level_consumed(&self) -> Option<u64> {
        let tops: Vec<&Frame> = self.frames.iter().filter(|f| f.depth == 1).collect();
        if tops.is_empty() {
            return None;
        }
        tops.iter().map(|f| f.consumed).sum()
    }

    /// The compute budget seen by the first top-level frame: the transaction's
    /// limit minus whatever ran before it (usually zero or a builtin's cost).
    pub fn first_budget(&self) -> Option<u64> {
        self.frames
            .iter()
            .find(|f| f.depth == 1)
            .and_then(|f| f.budget)
    }
}

pub fn is_precompile(program: &str) -> bool {
    matches!(
        program,
        "Ed25519SigVerify111111111111111111111111111"
            | "KeccakSecp256k11111111111111111111111111111"
            | "Secp256r1SigVerify1111111111111111111111111"
    )
}

fn close(t: &mut Trace, stack: &mut Vec<usize>, program: &str, outcome: Outcome) -> Option<usize> {
    // Normally the closing frame is on top; tolerate mismatches from truncation.
    let pos = stack
        .iter()
        .rposition(|&i| t.frames[i].program == program)?;
    let idx = stack[pos];
    stack.truncate(pos);
    t.frames[idx].outcome = outcome;
    Some(idx)
}

/// `Program <id> <rest>` where `<id>` is a base58 address (not `log:` etc.).
fn split_program_line(line: &str) -> Option<(&str, &str)> {
    let rest = line.strip_prefix("Program ")?;
    let (id, tail) = rest.split_once(' ')?;
    if id.ends_with(':') || id.len() < 32 || id.len() > 44 {
        return None;
    }
    if !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    Some((id, tail))
}

fn parse_consumed(rest: &str) -> Option<(u64, u64)> {
    let r = rest.strip_prefix("consumed ")?;
    let (used, r) = r.split_once(" of ")?;
    let of = r.strip_suffix(" compute units")?;
    Some((used.parse().ok()?, of.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(s: &[&str]) -> Vec<String> {
        s.iter().map(|l| l.to_string()).collect()
    }

    const JUP: &str = "JUP6LkbZbjS1jKKwapdHNy74zcZ3tLUZoi5QNyVTaV4";
    const AMM: &str = "675kPX9MHTjS2zt1qfr1NYHuzeLXfQM9H24wFSUt1Mp8";

    #[test]
    fn origin_is_first_failure_not_the_outer_frame() {
        let t = Trace::parse(&lines(&[
            "Program ComputeBudget111111111111111111111111111111 invoke [1]",
            "Program ComputeBudget111111111111111111111111111111 success",
            &format!("Program {JUP} invoke [1]"),
            "Program log: Instruction: Route",
            &format!("Program {AMM} invoke [2]"),
            "Program log: AMM error: Exceeded desired slippage limit.",
            &format!("Program {AMM} consumed 20000 of 180000 compute units"),
            &format!("Program {AMM} failed: custom program error: 0x1e"),
            &format!("Program {JUP} consumed 40000 of 199850 compute units"),
            &format!("Program {JUP} failed: custom program error: 0x1e"),
        ]));
        let o = &t.frames[t.origin.unwrap()];
        assert_eq!(o.program, AMM);
        assert_eq!(o.depth, 2);
        assert_eq!(o.top_index, 1);
        assert_eq!(o.consumed, Some(20000));
        assert_eq!(
            t.origin_logs(),
            &["Program log: AMM error: Exceeded desired slippage limit.".to_string()]
        );
        assert_eq!(
            t.frames[1].logs,
            vec!["Program log: Instruction: Route".to_string()]
        );
    }

    #[test]
    fn precompiles_do_not_shift_instruction_indices() {
        let mut t = Trace::parse(&lines(&[
            &format!("Program {JUP} invoke [1]"),
            &format!("Program {JUP} failed: custom program error: 0x1771"),
        ]));
        t.remap_instructions(&[
            Some("Ed25519SigVerify111111111111111111111111111".into()),
            Some(JUP.into()),
        ]);
        assert_eq!(t.frames[0].top_index, 1);
    }

    #[test]
    fn unmatched_first_failure_does_not_promote_a_later_one() {
        let t = Trace::parse(&lines(&[
            &format!("Program {JUP} invoke [1]"),
            &format!("Program {AMM} failed: custom program error: 0x1"),
            &format!("Program {JUP} failed: custom program error: 0x1"),
        ]));
        assert!(t.origin.is_none());
    }

    #[test]
    fn lost_closing_line_does_not_misparent() {
        let t = Trace::parse(&lines(&[
            &format!("Program {JUP} invoke [1]"),
            &format!("Program {AMM} invoke [2]"),
            &format!("Program {AMM} invoke [2]"),
        ]));
        assert_eq!(t.frames[2].parent, Some(0));
    }

    #[test]
    fn truncated_logs_are_flagged() {
        let t = Trace::parse(&lines(&[
            &format!("Program {JUP} invoke [1]"),
            "Log truncated",
        ]));
        assert!(t.truncated);
        assert_eq!(t.frames[0].outcome, Outcome::Incomplete);
        assert!(t.origin.is_none());
    }

    #[test]
    fn program_log_lines_are_not_mistaken_for_frames() {
        let t = Trace::parse(&lines(&[
            &format!("Program {JUP} invoke [1]"),
            "Program log: failed: not a frame",
            "Program data: AAAA",
            &format!("Program {JUP} success"),
        ]));
        assert_eq!(t.frames.len(), 1);
        assert_eq!(t.frames[0].logs.len(), 2);
        assert_eq!(t.frames[0].outcome, Outcome::Success);
    }
}
