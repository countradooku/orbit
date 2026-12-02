//! The Usage page on the phone: each account's limit windows (how much is
//! used, when it resets, when it runs out at the recent pace) from the
//! host's quota board, and tokens and cost over the last days by day,
//! model and project from the host's usage ledger. The board arrives as a
//! broadcast ([`CodeUpdate::Usage`](crate::CodeUpdate::Usage)); the stats
//! are read on demand.

use orbit_proto::{Command, QuotaStatus, Reply, UsageCommand, UsageQuery, UsageReply, UsageTotals};

use crate::core::OrbitCore;
use crate::model::MobileError;

/// One limit window of an account.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowRow {
    /// `5-hour`, `Weekly`.
    pub label: String,
    /// Share used, 0.0–1.0 (a refused window is full).
    pub used: f32,
    /// When it resets (Unix ms; 0 when unknown).
    pub resets_ms: u64,
    /// When it runs out at the recent pace, if before it resets.
    pub runs_out_ms: Option<u64>,
    pub refused: bool,
}

/// An account (a provider instance with its own sign-in).
#[derive(Debug, Clone, PartialEq)]
pub struct AccountRow {
    pub instance: String,
    pub name: String,
    pub plan: String,
    /// Why its limits can't be read, empty when they can.
    pub problem: String,
    pub windows: Vec<WindowRow>,
    pub limited: bool,
}

/// One line of the stats: a day, a model or a project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageLine {
    pub label: String,
    pub tokens: u64,
    pub cost_micros: u64,
    pub turns: u32,
}

/// Tokens and cost over a range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageSummary {
    pub total: UsageLine,
    pub days: Vec<UsageLine>,
    pub models: Vec<UsageLine>,
    pub projects: Vec<UsageLine>,
}

fn line(label: String, totals: &UsageTotals) -> UsageLine {
    UsageLine { label, tokens: totals.tokens(), cost_micros: totals.cost_micros, turns: totals.turns }
}

/// "$1.23", "12.4k tokens".
pub fn cost_label(micros: u64) -> String {
    format!("${:.2}", micros as f64 / 1_000_000.0)
}

pub fn tokens_label(tokens: u64) -> String {
    match tokens {
        t if t >= 1_000_000 => format!("{:.1}M tokens", t as f64 / 1_000_000.0),
        t if t >= 1_000 => format!("{:.1}k tokens", t as f64 / 1_000.0),
        t => format!("{t} tokens"),
    }
}

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

impl OrbitCore {
    /// Each account's limits as the host last read them.
    pub fn usage_accounts(&self) -> Vec<AccountRow> {
        let shared = self.inner.lock();
        let now = orbit_proto::now_ms();
        shared
            .view
            .state
            .quota
            .accounts
            .iter()
            .map(|a| AccountRow {
                instance: a.instance.clone(),
                name: a.name.clone(),
                plan: a.plan.clone().unwrap_or_default(),
                problem: match &a.status {
                    QuotaStatus::NoPlan(why) | QuotaStatus::Unavailable(why) => why.clone(),
                    _ => String::new(),
                },
                windows: a
                    .windows
                    .iter()
                    .map(|w| WindowRow {
                        label: w.label.clone(),
                        used: w.used(),
                        resets_ms: w.window.resets_ms,
                        runs_out_ms: w.runs_out_ms,
                        refused: w.window.rejected,
                    })
                    .collect(),
                limited: a.limited(now),
            })
            .collect()
    }

    /// Asks the host to read every account's limits now (the board follows
    /// as an update), and says this client looks at them.
    pub fn refresh_usage(&self) {
        self.inner.send_command(Command::Usage(UsageCommand::Seen), "");
        self.inner.send_command(Command::Usage(UsageCommand::Refresh { instance: None }), "Couldn’t read the limits");
    }

    /// Tokens and cost over the last `days` days.
    pub async fn usage_summary(&self, days: u32) -> Result<UsageSummary, MobileError> {
        let now = orbit_proto::now_ms();
        let query = UsageQuery { from_ms: now.saturating_sub(days as u64 * DAY_MS), to_ms: 0, project: None, instance: None, tz: String::new() };
        let stats = match self.inner.ask(Command::Usage(UsageCommand::Stats(query))).await? {
            Reply::Usage(reply) => match *reply {
                UsageReply::Stats(stats) => stats,
                _ => return Err(MobileError::host("The computer answered something else.")),
            },
            _ => return Err(MobileError::host("The computer answered something else.")),
        };
        Ok(UsageSummary {
            total: line("Total".into(), &stats.totals),
            days: stats.days.iter().rev().map(|d| line(d.date.clone(), &d.totals)).collect(),
            models: stats.models.iter().map(|g| line(g.label.clone(), &g.totals)).collect(),
            projects: stats.projects.iter().map(|g| line(g.label.clone(), &g.totals)).collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_read_short() {
        assert_eq!(cost_label(1_234_567), "$1.23");
        assert_eq!(tokens_label(950), "950 tokens");
        assert_eq!(tokens_label(12_400), "12.4k tokens");
        assert_eq!(tokens_label(3_200_000), "3.2M tokens");
    }
}
