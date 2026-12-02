//! Outside agents ([`OutsideCommand`]): the milestone feed (`orbit events
//! …`), sign-ins with approval levels (`orbit mcp sign-ins`, `orbit mcp
//! revoke`, `orbit mcp install --level`), and what a sign-in lets the MCP
//! server do.

use std::time::Duration;

use orbit_proto::*;
use serde_json::{Map, Value, json};

use crate::conn::Conn;
use crate::error::CliError;
use crate::exec::{Ctx, Outcome, duration};
use crate::render::ago_or_in;
use crate::spec::{Spec, exit};

fn s<'a>(args: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    args.get(name).and_then(Value::as_str).filter(|v| !v.is_empty())
}

fn flag(args: &Map<String, Value>, name: &str) -> bool {
    args.get(name).and_then(Value::as_bool).unwrap_or(false)
}

fn int(args: &Map<String, Value>, name: &str) -> Option<u64> {
    args.get(name).and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
}

fn unexpected() -> CliError {
    CliError::engine("Unexpected reply.")
}

pub async fn call(conn: &Conn, command: OutsideCommand) -> Result<Reply, CliError> {
    conn.call(Command::Host(HostCommand::Outside(command))).await
}

pub fn milestone_json(m: &Milestone) -> Value {
    json!({
        "seq": m.seq,
        "at_ms": m.at_ms,
        "kind": m.kind,
        "thread": m.thread.map(|t| t.to_string()),
        "run": m.run.map(|r| r.to_string()),
        "title": m.title,
        "detail": (!m.detail.is_empty()).then_some(&m.detail),
    })
}

fn milestone_line(m: &Milestone) -> String {
    let what = m.thread.map(|t| t.to_string()).or_else(|| m.run.map(|r| r.to_string())).unwrap_or_default();
    let detail = if m.detail.is_empty() { String::new() } else { format!("  {}", crate::json::one_line(&m.detail, 70)) };
    format!("{:>5}  {}  {:<20} {what}  {}{detail}", m.seq, ago_or_in(m.at_ms), m.kind, crate::json::one_line(&m.title, 40))
}

fn grant_json(g: &AgentGrant) -> Value {
    json!({
        "id": g.id,
        "name": g.name,
        "level": g.level.id(),
        "created_ms": g.created_ms,
        "expires_ms": g.expires_ms,
        "last_used_ms": (g.last_used_ms > 0).then_some(g.last_used_ms),
    })
}

fn subscription_json(s: &MilestoneSubscription) -> Value {
    json!({
        "id": s.id,
        "url": s.url,
        "kinds": s.kinds,
        "expires_ms": s.expires_ms,
        "failures": s.failures,
        "last_error": (!s.last_error.is_empty()).then_some(&s.last_error),
    })
}

fn kinds(args: &Map<String, Value>) -> Vec<String> {
    s(args, "kind").unwrap_or_default().split(',').map(|k| k.trim().to_owned()).filter(|k| !k.is_empty()).collect()
}

pub async fn run(ctx: &Ctx, conn: &Conn, path: &[&str], args: &Map<String, Value>) -> Result<Outcome, CliError> {
    match path {
        ["events", "list"] => {
            let after = int(args, "after").unwrap_or(0);
            let wanted = kinds(args);
            let follow = flag(args, "follow") && ctx.origin == crate::exec::Origin::Cli;
            let limit = int(args, "limit").unwrap_or(0) as u32;
            let Reply::Host(HostReply::Outside(OutsideReply::Milestones { items, latest })) =
                call(conn, OutsideCommand::Milestones { after, limit }).await?
            else {
                return Err(unexpected());
            };
            let items: Vec<Milestone> = items.into_iter().filter(|m| m.wanted(&wanted)).collect();
            if !follow {
                let human = if items.is_empty() { "No milestones yet.".to_owned() } else { items.iter().map(milestone_line).collect::<Vec<_>>().join("\n") };
                return Ok(Outcome::ok(json!({"latest": latest, "milestones": items.iter().map(milestone_json).collect::<Vec<_>>()}), human));
            }
            for m in &items {
                println!("{}", if ctx.json() { milestone_json(m).to_string() } else { milestone_line(m) });
            }
            let mut seen = latest;
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let Reply::Host(HostReply::Outside(OutsideReply::Milestones { items, latest })) =
                    call(conn, OutsideCommand::Milestones { after: seen, limit: 0 }).await?
                else {
                    return Err(unexpected());
                };
                for m in items.iter().filter(|m| m.wanted(&wanted)) {
                    println!("{}", if ctx.json() { milestone_json(m).to_string() } else { milestone_line(m) });
                }
                seen = latest.max(seen);
            }
        }
        ["events", "subscribe"] => {
            let url = s(args, "url").unwrap_or_default().to_owned();
            let lease = duration(s(args, "lease").unwrap_or("1h"))?.map(|d| d.as_secs().div_ceil(60) as u32).unwrap_or(60);
            let secret = s(args, "secret").unwrap_or_default().to_owned();
            let command = match s(args, "renew") {
                Some(id) => OutsideCommand::Renew { id: id.to_owned(), lease_minutes: lease },
                None => OutsideCommand::Subscribe { url, secret, kinds: kinds(args), lease_minutes: lease },
            };
            let Reply::Host(HostReply::Outside(OutsideReply::Subscription(sub))) = call(conn, command).await? else {
                return Err(unexpected());
            };
            let human = format!("{} posts to {} until {}. Renew with `orbit events subscribe --renew {}`.", sub.id, sub.url, ago_or_in(sub.expires_ms), sub.id);
            Ok(Outcome::ok(subscription_json(&sub), human))
        }
        ["events", "unsubscribe"] => {
            let id = s(args, "id").unwrap_or_default().to_owned();
            call(conn, OutsideCommand::Unsubscribe { id: id.clone() }).await?;
            Ok(Outcome::ok(json!({"id": id, "ended": true}), format!("Ended {id}.")))
        }
        ["events", "subscriptions"] => {
            let Reply::Host(HostReply::Outside(OutsideReply::Subscriptions(list))) = call(conn, OutsideCommand::Subscriptions).await? else {
                return Err(unexpected());
            };
            let human = if list.is_empty() {
                "No subscriptions.".to_owned()
            } else {
                list.iter().map(|s| format!("{}  {}  until {}", s.id, s.url, ago_or_in(s.expires_ms))).collect::<Vec<_>>().join("\n")
            };
            Ok(Outcome::ok(json!(list.iter().map(subscription_json).collect::<Vec<_>>()), human))
        }
        ["mcp", "sign-ins"] => {
            let Reply::Host(HostReply::Outside(OutsideReply::Grants(list))) = call(conn, OutsideCommand::Grants).await? else {
                return Err(unexpected());
            };
            let human = if list.is_empty() {
                "No outside agent is signed in. Sign one in with `orbit mcp install --level read-only`.".to_owned()
            } else {
                list.iter()
                    .map(|g| {
                        let used = if g.last_used_ms == 0 { "never used".to_owned() } else { format!("used {}", ago_or_in(g.last_used_ms)) };
                        format!("{}  {:<16} {:<12} {used}, expires {}", g.id, g.name, g.level.label(), ago_or_in(g.expires_ms))
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            Ok(Outcome::ok(json!(list.iter().map(grant_json).collect::<Vec<_>>()), human))
        }
        ["mcp", "revoke"] => {
            let id = s(args, "id").unwrap_or_default().to_owned();
            call(conn, OutsideCommand::Revoke { id: id.clone() }).await?;
            Ok(Outcome::ok(json!({"id": id, "revoked": true}), format!("Revoked {id}: its agent can no longer use Orbit.")))
        }
        _ => Err(CliError::usage("Unknown command.")),
    }
}

/// Signs an agent in at `level` for `orbit mcp install`: its token.
pub async fn grant(ctx: &Ctx, name: &str, level: AgentLevel) -> Result<(AgentGrant, String), CliError> {
    let conn = ctx.conn().await?;
    let Reply::Host(HostReply::Outside(OutsideReply::Granted { grant, token })) =
        call(&conn, OutsideCommand::Grant { name: name.to_owned(), level }).await?
    else {
        return Err(unexpected());
    };
    Ok((grant, token))
}

/// The sign-in behind `token`, as the host sees it now.
pub async fn check(ctx: &Ctx, token: &str) -> Result<AgentGrant, CliError> {
    let conn = ctx.conn().await?;
    match call(&conn, OutsideCommand::Check { token: token.to_owned() }).await {
        Ok(Reply::Host(HostReply::Outside(OutsideReply::Grant(grant)))) => Ok(grant),
        Ok(_) => Err(unexpected()),
        Err(e) => Err(CliError::new(exit::FAILED, e.message).hint("Ask the user to sign this agent in again: `orbit mcp install --level …`.")),
    }
}

/// Whether a sign-in at `level` may run `spec` with `args`; the reason
/// when not.
pub fn allowed(level: AgentLevel, spec: &Spec, args: &Map<String, Value>) -> Result<(), String> {
    let Some(tool) = spec.tool.as_ref() else { return Err("That isn't a tool.".into()) };
    match level {
        AgentLevel::Full => Ok(()),
        AgentLevel::ReadOnly if tool.read_only => Ok(()),
        AgentLevel::ReadOnly => Err(format!("This sign-in is read only, so “{}” isn't allowed.", tool.name)),
        AgentLevel::Supervised => {
            if spec.path.first() == Some(&"workflow") && !tool.read_only {
                return Err("Managing workflow runs needs a Full access sign-in.".into());
            }
            if tool.destructive {
                return Err(format!("“{}” can't be undone, so it needs a Full access sign-in.", tool.name));
            }
            let access = s(args, "access").unwrap_or_default();
            if matches!(access, "full" | "auto-edit" | "autoedit") {
                return Err("A supervised sign-in starts agents that ask before acting: leave --access out, or use ask or readonly.".into());
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_cap_what_a_sign_in_may_call() {
        let read = crate::spec::tool("list_threads").unwrap();
        let start = crate::spec::tool("start_thread").unwrap();
        let cancel = crate::spec::tool("cancel_workflow").unwrap();
        let none = Map::new();
        assert!(allowed(AgentLevel::ReadOnly, read, &none).is_ok());
        assert!(allowed(AgentLevel::ReadOnly, start, &none).is_err());
        assert!(allowed(AgentLevel::Supervised, start, &none).is_ok());
        let mut full = Map::new();
        full.insert("access".into(), json!("full"));
        assert!(allowed(AgentLevel::Supervised, start, &full).is_err());
        assert!(allowed(AgentLevel::Supervised, cancel, &none).is_err());
        assert!(allowed(AgentLevel::Full, cancel, &none).is_ok());
    }
}
