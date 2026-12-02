//! Guest links ([`GuestCommand`]) and Tailscale HTTPS serve
//! ([`TailscaleCommand`]); see `orbit_proto::guest`.
//!
//! A guest link is a token for one thread. The web listener (the webhook
//! one, started while a link is live) answers:
//!
//! * `GET /guest/<token>`: the page, self-contained (no outside scripts,
//!   styles or fonts), which polls
//! * `GET /guest/<token>/thread`: the thread's title, state and messages
//!   (what was said; tool steps as one line each), and posts
//! * `POST /guest/<token>/reply` (`{"name": …, "text": …}`): a message,
//!   sent to the thread marked as the guest's; refused on a view-only link,
//!   at most 20 a minute.
//!
//! Links live in `<data>/guest-links.json`, tokens as BLAKE3 hashes. An
//! unknown, expired or revoked token answers 404, the same for all three.

use std::collections::VecDeque;
use std::path::PathBuf;

use orbit_proto::*;
use serde::{Deserialize, Serialize};
use sonic_rs::JsonValueTrait as _;

use super::orchestrator::{CommandResult, Orchestrator, Outcome};
use crate::automations::listener::Answer;

const LINKS_FILE: &str = "guest-links.json";
const HOUR_MS: u64 = 3_600_000;
const REPLIES_PER_MINUTE: usize = 20;
/// Messages a page shows, newest last.
const ITEMS_SHOWN: usize = 200;

#[derive(Default)]
pub(crate) struct GuestState {
    links: Option<Vec<Record>>,
    replies: VecDeque<u64>,
    /// `https://…ts.net` while Tailscale serves the listener.
    pub(crate) serve_url: Option<String>,
    /// Tests read the clock from here.
    pub(crate) clock: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Record {
    id: String,
    thread: u64,
    label: String,
    reply: bool,
    token_hash: String,
    created_ms: u64,
    expires_ms: u64,
    #[serde(default)]
    last_seen_ms: u64,
}

impl Record {
    fn public(&self) -> GuestLink {
        GuestLink {
            id: self.id.clone(),
            thread: ThreadId(self.thread),
            label: self.label.clone(),
            reply: self.reply,
            created_ms: self.created_ms,
            expires_ms: self.expires_ms,
            last_seen_ms: self.last_seen_ms,
        }
    }
}

fn hash(token: &str) -> String {
    blake3::hash(token.as_bytes()).to_hex().to_string()
}

fn random(chars: usize) -> String {
    let mut out = String::new();
    while out.len() < chars {
        out.push_str(&uuid::Uuid::new_v4().simple().to_string());
    }
    out.truncate(chars);
    out
}

impl Orchestrator {
    fn guest_now(&self) -> u64 {
        self.guests.clock.unwrap_or_else(now_ms)
    }

    fn links_path(&self) -> PathBuf {
        self.store.dir().join(LINKS_FILE)
    }

    fn links(&mut self) -> &mut Vec<Record> {
        if self.guests.links.is_none() {
            let list: Vec<Record> = std::fs::read_to_string(self.links_path()).ok().and_then(|t| sonic_rs::from_str(&t).ok()).unwrap_or_default();
            self.guests.links = Some(list);
        }
        self.guests.links.get_or_insert_default()
    }

    fn save_links(&mut self) -> Result<(), String> {
        let now = self.guest_now();
        self.links().retain(|l| l.expires_ms > now);
        let text = sonic_rs::to_string_pretty(self.links()).map_err(|e| e.to_string())?;
        let path = self.links_path();
        let tmp = path.with_extension("json.tmp");
        crate::private_fs::write(&tmp, text.as_bytes()).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| format!("Couldn't save the guest links: {e}"))
    }

    /// Whether a guest link is live (the web listener must run).
    pub(crate) fn guests_active(&mut self) -> bool {
        let now = self.guest_now();
        self.links().iter().any(|l| l.expires_ms > now)
    }

    /// Where guests reach this host: the tailnet's HTTPS address when
    /// Tailscale serves it, else the listener's own address.
    fn guest_base(&self) -> String {
        match &self.guests.serve_url {
            Some(url) => url.trim_end_matches('/').to_owned(),
            None => format!("http://{}", crate::automations::listener::address()),
        }
    }

    pub(crate) fn guest_command(&mut self, command: GuestCommand) -> CommandResult {
        let now = self.guest_now();
        match command {
            GuestCommand::Create { thread, label, reply, hours } => {
                let record = self.store.thread(thread).ok_or("That thread no longer exists.")?;
                if record.archived {
                    return Err("That thread is archived.".into());
                }
                let token = random(40);
                let hours = hours.clamp(1, 720) as u64;
                let link = Record {
                    id: format!("gst_{}", random(8)),
                    thread: thread.0,
                    label: label.trim().chars().take(60).collect(),
                    reply,
                    token_hash: hash(&token),
                    created_ms: now,
                    expires_ms: now + hours * HOUR_MS,
                    last_seen_ms: 0,
                };
                let public = link.public();
                self.links().push(link);
                self.save_links()?;
                self.ensure_webhook_listener();
                let url = format!("{}/guest/{token}", self.guest_base());
                Ok(Reply::Host(HostReply::Guest(GuestReply::Created { link: public, url })))
            }
            GuestCommand::List { thread } => {
                let list = self
                    .links()
                    .iter()
                    .filter(|l| l.expires_ms > now && l.thread != 0 && thread.is_none_or(|t| t.0 == l.thread))
                    .map(Record::public)
                    .collect();
                Ok(Reply::Host(HostReply::Guest(GuestReply::Links(list))))
            }
            GuestCommand::Revoke { id } => {
                let before = self.links().len();
                self.links().retain(|l| l.id != id);
                if self.links().len() == before {
                    return Err("There is no such guest link.".into());
                }
                self.save_links()?;
                Ok(Reply::Done)
            }
        }
    }

    /// A request under `/guest/`.
    pub(crate) fn guest_request(&mut self, rest: &str, request: WebhookRequest) -> Answer {
        let rest = rest.trim_end_matches('/');
        let (token, action) = rest.split_once('/').unwrap_or((rest, ""));
        let now = self.guest_now();
        let wanted = hash(token);
        let gone = || Answer::json(404, "not_found", "This link has expired or was taken back.");
        let Some(index) = self.links().iter().position(|l| l.token_hash == wanted && l.expires_ms > now) else { return gone() };
        let link = self.links()[index].clone();
        let thread = ThreadId(link.thread);
        if self.store.thread(thread).is_none_or(|t| t.archived) {
            return gone();
        }
        // Seen at most once a minute on disk.
        if now.saturating_sub(link.last_seen_ms) > 60_000 {
            self.links()[index].last_seen_ms = now;
            let _ = self.save_links();
        }
        match (request.method.as_str(), action) {
            ("GET", "") => Answer::html(200, page(link.reply)),
            ("GET", "thread") => Answer::raw_json(200, self.guest_view(thread, link.reply)),
            ("POST", "reply") => self.guest_reply(thread, &link, &request.body, now),
            _ => Answer::json(404, "not_found", "Nothing here."),
        }
    }

    fn guest_view(&mut self, thread: ThreadId, reply: bool) -> String {
        let record = self.store.thread(thread).cloned();
        let was_loaded = self.store.timeline(thread).is_some();
        let items: Vec<Item> = self.store.load_timeline(thread).map(|t| t.items().to_vec()).unwrap_or_default();
        if !was_loaded && !self.open.contains(&thread) && self.runtimes.get(&thread).is_none_or(|r| r.turn.is_none()) {
            self.unload_timeline(thread);
        }
        let mut shown: Vec<sonic_rs::Value> = Vec::new();
        for item in items.iter().rev() {
            if shown.len() >= ITEMS_SHOWN {
                break;
            }
            let (who, text) = match &item.body {
                ItemBody::User(m) => ("you", m.text.clone()),
                ItemBody::Assistant { text } => ("agent", text.clone()),
                ItemBody::Tool(call) if !call.title.trim().is_empty() => ("step", call.title.clone()),
                _ => continue,
            };
            let mut o = sonic_rs::Object::new();
            o.insert("who", who);
            o.insert("text", text.as_str());
            shown.push(o.into());
        }
        shown.reverse();
        let mut root = sonic_rs::Object::new();
        root.insert("title", record.as_ref().map(|t| t.title.clone()).unwrap_or_default().as_str());
        let state = match record.as_ref().map(|t| &t.status) {
            Some(s) if s.is_busy() => "working",
            Some(ThreadStatus::Failed { .. }) => "failed",
            _ => "idle",
        };
        root.insert("state", state);
        root.insert("reply", reply);
        root.insert("items", sonic_rs::Value::from(shown));
        sonic_rs::to_string(&root).unwrap_or_default()
    }

    fn guest_reply(&mut self, thread: ThreadId, link: &Record, body: &[u8], now: u64) -> Answer {
        if !link.reply {
            return Answer::json(403, "view_only", "This link only shows the thread.");
        }
        while self.guests.replies.front().is_some_and(|t| now.saturating_sub(*t) >= 60_000) {
            self.guests.replies.pop_front();
        }
        if self.guests.replies.len() >= REPLIES_PER_MINUTE {
            return Answer::json(429, "rate_limited", "Too many messages: wait a minute.");
        }
        let Ok(value) = sonic_rs::from_slice::<sonic_rs::Value>(body) else {
            return Answer::json(400, "bad_request", "Send {\"name\": …, \"text\": …}.");
        };
        let text = value.get("text").and_then(|v| v.as_str()).unwrap_or_default().trim().to_owned();
        let name = value.get("name").and_then(|v| v.as_str()).unwrap_or_default().trim().chars().take(40).collect::<String>();
        if text.is_empty() || text.len() > 20_000 {
            return Answer::json(400, "bad_request", "Write a message (at most 20,000 characters).");
        }
        let who = if !name.is_empty() {
            name
        } else if !link.label.is_empty() {
            link.label.clone()
        } else {
            "a guest".to_owned()
        };
        self.guests.replies.push_back(now);
        match self.send(thread, format!("[From {who}, through a guest link]\n\n{text}"), Vec::new(), false) {
            Ok(_) => Answer::json(202, "sent", "Sent."),
            Err(e) => Answer::json(409, "refused", &e),
        }
    }

    // ── Tailscale ────────────────────────────────────────────────────────

    pub(crate) fn tailscale_command(&mut self, command: TailscaleCommand) -> Outcome {
        let port = crate::automations::listener::address().port();
        if let TailscaleCommand::Serve { on: true } = command {
            // The listener must be up to be served.
            self.ensure_webhook_listener_now();
        }
        let tx = self.internal_tx.clone();
        Outcome::Deferred(Box::pin(async move {
            let status = match command {
                TailscaleCommand::Status => tailscale_status(port).await,
                TailscaleCommand::Serve { on } => {
                    let target = format!("http://127.0.0.1:{port}");
                    let args: Vec<&str> = if on { vec!["serve", "--bg", "--https=443", &target] } else { vec!["serve", "--https=443", "off"] };
                    if let Err(e) = tailscale(&args).await {
                        return Err(format!("tailscale serve didn't {}: {e}", if on { "start" } else { "stop" }));
                    }
                    tailscale_status(port).await
                }
            };
            let url = status.serving.then(|| status.url.clone());
            let _ = super::forge::on_engine(&tx, move |o| {
                o.guests.serve_url = url;
                Ok(Reply::Done)
            })
            .await;
            Ok(Reply::Host(HostReply::Tailscale(status)))
        }))
    }

    /// Starts the web listener even with no webhook or link yet.
    fn ensure_webhook_listener_now(&mut self) {
        self.guests.links.get_or_insert_default();
        // A placeholder link that never matches keeps it wanted.
        if !self.guests_active() {
            let now = self.guest_now();
            self.links().push(Record {
                id: "gst_serve".into(),
                thread: 0,
                label: String::new(),
                reply: false,
                token_hash: hash(&random(40)),
                created_ms: now,
                expires_ms: now + 24 * HOUR_MS,
                last_seen_ms: 0,
            });
        }
        self.ensure_webhook_listener();
    }
}

async fn tailscale(args: &[&str]) -> Result<String, String> {
    let program = if cfg!(target_os = "macos") && !which("tailscale") {
        "/Applications/Tailscale.app/Contents/MacOS/Tailscale"
    } else {
        "tailscale"
    };
    let out = tokio::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .map_err(|e| format!("the tailscale CLI didn't run ({e})"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

fn which(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| std::env::split_paths(&paths).any(|d| d.join(program).is_file()))
}

/// Reads `tailscale status --json` and `tailscale serve status --json`.
async fn tailscale_status(port: u16) -> TailscaleStatus {
    let mut status = TailscaleStatus::default();
    let text = match tailscale(&["status", "--json"]).await {
        Ok(text) => text,
        Err(e) if e.contains("didn't run") => {
            status.error = "Tailscale isn't installed here: install it from tailscale.com and sign in.".into();
            return status;
        }
        Err(e) => {
            status.installed = true;
            status.error = format!("Tailscale isn't connected: {e}");
            return status;
        }
    };
    status.installed = true;
    parse_status(&text, &mut status);
    if !status.running {
        status.error = "Tailscale isn't connected: run `tailscale up`.".into();
        return status;
    }
    if let Ok(serve) = tailscale(&["serve", "status", "--json"]).await {
        status.serving = serve_targets_port(&serve, port);
    }
    if status.serving {
        status.url = format!("https://{}", status.dns_name);
    }
    status
}

/// The backend state and this machine's DNS name from `tailscale status --json`.
pub(crate) fn parse_status(text: &str, status: &mut TailscaleStatus) {
    let Ok(v) = sonic_rs::from_str::<sonic_rs::Value>(text) else { return };
    status.running = v.get("BackendState").and_then(|s| s.as_str()) == Some("Running");
    status.dns_name = v.get("Self").and_then(|s| s.get("DNSName")).and_then(|d| d.as_str()).unwrap_or_default().trim_end_matches('.').to_owned();
}

/// Whether `tailscale serve status --json` forwards to the listener's port.
pub(crate) fn serve_targets_port(text: &str, port: u16) -> bool {
    text.contains(&format!("127.0.0.1:{port}")) || text.contains(&format!("localhost:{port}"))
}

/// The guest page: plain HTML, CSS and a little script, nothing fetched
/// from elsewhere. Text is put in with `textContent`, never as markup.
fn page(reply: bool) -> String {
    let form = if reply {
        r#"<form id="f"><input id="n" placeholder="Your name" maxlength="40"><textarea id="t" placeholder="Write a message" rows="3"></textarea><button>Send</button><p id="e"></p></form>"#
    } else {
        r#"<p class="note">This link shows the thread; it can't send messages.</p>"#
    };
    format!(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><meta name="robots" content="noindex"><title>Orbit thread</title>
<style>body{{font:15px/1.5 system-ui,sans-serif;max-width:46rem;margin:0 auto;padding:1rem;color:#1d1d1f;background:#fafafa}}@media(prefers-color-scheme:dark){{body{{color:#e8e8ea;background:#151517}}.m{{background:#202024}}input,textarea{{background:#202024;color:inherit}}}}h1{{font-size:1.2rem;margin:.2rem 0}}.s{{color:#888;font-size:.85rem}}.m{{background:#fff;border-radius:10px;padding:.6rem .8rem;margin:.6rem 0;white-space:pre-wrap;word-wrap:break-word}}.who{{font-size:.75rem;color:#888;margin-bottom:.2rem}}.step{{color:#888;font-size:.85rem;margin:.2rem .8rem}}form{{display:grid;gap:.5rem;margin-top:1rem}}input,textarea{{font:inherit;padding:.5rem;border:1px solid #8884;border-radius:8px}}button{{font:inherit;padding:.5rem;border-radius:8px;border:0;background:#4f46e5;color:#fff}}#e{{color:#c33;margin:0}}.note{{color:#888}}</style></head>
<body><h1 id="h">Loading…</h1><div class="s" id="st"></div><div id="l"></div>{form}
<script>
const base=location.pathname.replace(/\/$/,'');
function el(t,c,x){{const e=document.createElement(t);if(c)e.className=c;if(x!=null)e.textContent=x;return e}}
async function load(){{try{{const r=await fetch(base+'/thread',{{cache:'no-store'}});if(!r.ok){{document.getElementById('h').textContent='This link has expired.';return}}const d=await r.json();document.getElementById('h').textContent=d.title||'Thread';document.getElementById('st').textContent=d.state==='working'?'The agent is working…':'';const l=document.getElementById('l');const atEnd=innerHeight+scrollY>=document.body.scrollHeight-40;l.replaceChildren(...d.items.map(i=>{{if(i.who==='step')return el('div','step','· '+i.text);const m=el('div','m');m.append(el('div','who',i.who==='agent'?'Agent':'Message'),el('div','',i.text));return m}}));if(atEnd)scrollTo(0,document.body.scrollHeight)}}catch(e){{}}}}
const f=document.getElementById('f');if(f)f.onsubmit=async ev=>{{ev.preventDefault();const t=document.getElementById('t');const n=document.getElementById('n');const e=document.getElementById('e');e.textContent='';const r=await fetch(base+'/reply',{{method:'POST',headers:{{'content-type':'application/json'}},body:JSON.stringify({{name:n.value,text:t.value}})}});if(r.ok){{t.value='';load()}}else{{try{{e.textContent=(await r.json()).message}}catch(_){{e.textContent='It wasn’t sent.'}}}}}};
load();setInterval(load,3000);
</script></body></html>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tailscale_status_names_the_machine_and_what_it_serves() {
        let mut s = TailscaleStatus::default();
        parse_status(r#"{"BackendState":"Running","Self":{"DNSName":"studio.tail1234.ts.net."}}"#, &mut s);
        assert!(s.running);
        assert_eq!(s.dns_name, "studio.tail1234.ts.net");
        assert!(serve_targets_port(r#"{"Web":{"studio:443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:7845"}}}}}"#, 7845));
        assert!(!serve_targets_port("{}", 7845));
    }

    #[test]
    fn the_page_fetches_nothing_from_elsewhere() {
        let p = page(true);
        assert!(!p.contains("http://") && !p.contains("https://") && !p.contains("innerHTML"));
        assert!(page(false).contains("can't send messages"));
    }
}
