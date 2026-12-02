//! `orbit pair` against a host that shares this computer: the link and
//! code it prints pair a device, and an agent can't run it.

use std::sync::Arc;
use std::time::Duration;

use orbit_cli::Env;
use orbit_core::{EngineHandle, EngineOptions};
use orbit_net::host::HostControl;
use orbit_proto::*;
use serde_json::Value;

struct Host {
    engine: EngineHandle,
    endpoint: orbit_net::endpoint::LocalEndpoint,
    control: Arc<HostControl>,
    data: tempfile::TempDir,
}

impl Drop for Host {
    fn drop(&mut self) {
        if let Some(share) = self.control.share() {
            let _ = share.command(ShareCommand::Disable);
        }
        self.endpoint.close();
        self.engine.shutdown();
    }
}

impl Host {
    fn start() -> Self {
        let data = tempfile::tempdir().unwrap();
        let engine = EngineHandle::start(EngineOptions { data_dir: data.path().to_owned(), probe_providers: false }).unwrap();
        let control = Arc::new(HostControl::default());
        let options = orbit_net::endpoint::EndpointOptions { control: Some(control.clone()), local: true };
        let endpoint = orbit_net::endpoint::start_with(engine.clone(), data.path(), "host", options).unwrap();
        control.set_share(orbit_net::share::Share::start(engine.clone(), control.clone(), data.path()));
        Self { engine, endpoint, control, data }
    }

    fn share(&self, command: ShareCommand) -> ShareStatus {
        self.control.share().unwrap().command(command).unwrap()
    }

    fn env(&self) -> Env {
        Env { data: Some(self.data.path().to_owned()), ..Env::default() }
    }

    fn run(&self, env: Env, args: &[&str]) -> (i32, String, String) {
        let argv: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = orbit_cli::run(&argv, env, &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }
}

#[test]
fn pair_prints_a_link_that_pairs_one_device() {
    let host = Host::start();
    // Not shared: it says how to turn sharing on.
    let (code, _, err) = host.run(host.env(), &["pair", "--no-wait"]);
    assert_ne!(code, 0);
    assert!(err.contains("isn’t shared"), "{err}");

    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    assert!(host.share(ShareCommand::Enable { listen: format!("127.0.0.1:{port}") }).enabled);
    let (code, out, err) = host.run(host.env(), &["pair", "--json"]);
    assert_eq!(code, 0, "{out}{err}");
    let reply: Value = serde_json::from_str(out.trim()).unwrap();
    let result = &reply["result"];
    let url = format!("ws://127.0.0.1:{port}/");
    assert_eq!(result["host"], url.as_str());
    let pair_code = result["code"].as_str().unwrap().to_owned();
    let key = result["key"].as_str().unwrap().to_owned();
    assert_eq!(key.len(), 64, "the host key rides in the link");
    assert_eq!(result["link"], orbit_net::share::pair_link(&url, &pair_code, &key).as_str());
    let link = result["link"].as_str().unwrap().to_owned();
    let expires = result["expires_ms"].as_u64().unwrap();
    assert!(expires > now_ms() + 9 * 60_000 && expires <= now_ms() + orbit_net::share::CODE_TTL_MS, "ten minutes");
    assert_eq!(host.share(ShareCommand::Status).code.map(|c| c.code), Some(pair_code.clone()));

    // The human form draws the QR code with the link and the code.
    let (code, out, _) = host.run(host.env(), &["pair", "--no-wait"]);
    assert_eq!(code, 0);
    assert!(out.contains("orbit://pair?host=") && (out.contains('▀') || out.contains('█')), "{out}");
    let fresh = host.share(ShareCommand::Status).code.unwrap().code;
    assert_ne!(fresh, pair_code, "each run makes a fresh code; the last one stops working");

    // Waiting, without a terminal to ask in: it names the device and its
    // digits and leaves the decision to the window.
    let waiting = {
        let env = host.env();
        let argv = vec!["pair".to_owned()];
        std::thread::spawn(move || {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let code = orbit_cli::run(&argv, env, &mut out, &mut err);
            (code, String::from_utf8(out).unwrap())
        })
    };
    let code_now = loop {
        let status = host.share(ShareCommand::Status);
        if let Some(c) = status.code.filter(|c| c.code != fresh) {
            break c.code;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let (digits_tx, digits_rx) = std::sync::mpsc::channel();
    let device = {
        // Through the link: the device pins the key it carries.
        let (pinned, _) = orbit_net::share::parse_pair_link(&link).unwrap();
        assert!(pinned.ends_with(&format!("#key={key}")));
        std::thread::spawn(move || orbit_net::share::pair(&pinned, &code_now, "Laptop", |d| digits_tx.send(d).unwrap()))
    };
    let digits = digits_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    let (code, out) = waiting.join().unwrap();
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("“Laptop”") && out.contains(&digits) && out.contains("allow it in Orbit"), "{out}");
    // Allowed at the host, the device pairs, and the code is used up.
    let request = host.share(ShareCommand::Status).pending[0].id;
    host.share(ShareCommand::Confirm { request, accept: true });
    let paired = device.join().unwrap().unwrap();
    assert_eq!(paired.url, format!("{url}#key={key}"));
    let status = host.share(ShareCommand::Status);
    assert_eq!(status.devices.len(), 1);
    assert!(status.code.is_none(), "one device per code");
}

#[test]
fn an_agent_cannot_pair_a_device() {
    let host = Host::start();
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    host.share(ShareCommand::Enable { listen: format!("127.0.0.1:{port}") });
    let env = Env { thread: Some("thr_1".into()), ..host.env() };
    let (code, _, err) = host.run(env, &["pair", "--no-wait"]);
    assert_ne!(code, 0);
    assert!(err.contains("agent’s thread"), "{err}");
    assert!(host.share(ShareCommand::Status).code.is_none(), "no code was made");
    // And it is no MCP tool.
    let (_, out, _) = host.run(host.env(), &["help", "--json"]);
    let help: Value = serde_json::from_str(out.trim()).unwrap();
    let text = help.to_string();
    assert!(text.contains("\"pair\""), "the command is listed");
    let tools = orbit_cli::mcp::tools();
    let names: Vec<&str> = tools["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(!names.is_empty() && names.iter().all(|n| !n.contains("pair")), "{names:?}");
}
