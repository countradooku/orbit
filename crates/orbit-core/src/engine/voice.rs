//! Dictation transcribed on this host ([`Command::Voice`]).
//!
//! A client that dictates "on the thread's host" records on its own
//! microphone and sends the recording here; Whisper runs on this machine
//! from a model store of its own (`<data>/voice-models`), on the same
//! dictation worker the desktop app uses: one thread, the model loaded on
//! first use and dropped when idle. Models come from the pinned catalog
//! only, are downloaded over HTTPS when a client asks, and are checked
//! against the catalog's SHA-256 before use. Audio is never written to disk.
//!
//! Built with the `voice` feature (orbitd and the desktop's own engine);
//! without it the host says it has no speech recognition.

use orbit_proto::*;

use super::orchestrator::{Orchestrator, Outcome};

/// What a host without speech recognition answers.
#[cfg(not(feature = "voice"))]
const NO_VOICE: &str = "This host has no speech recognition. Dictate with Whisper in Orbit instead.";

/// The host's dictation worker, started on first use.
#[derive(Default)]
pub(crate) struct VoiceState {
    #[cfg(feature = "voice")]
    worker: Option<orbit_voice::worker::Worker>,
}

impl Orchestrator {
    pub(crate) fn voice_command(&mut self, command: VoiceCommand) -> Outcome {
        if let VoiceCommand::Transcribe(transcription) = &command
            && let Err(err) = check_recording(transcription)
        {
            return Outcome::Ready(Err(err));
        }
        #[cfg(feature = "voice")]
        {
            on_host::handle(self, command)
        }
        #[cfg(not(feature = "voice"))]
        {
            let _ = (command, &self.voice);
            Outcome::Ready(Err(NO_VOICE.into()))
        }
    }
}

/// Checks a recording before it reaches the recognizer.
pub(crate) fn check_recording(transcription: &Transcription) -> Result<(), String> {
    if transcription.audio.is_empty() {
        return Err("Nothing was recorded.".into());
    }
    if transcription.audio.len() > MAX_TRANSCRIBE_SAMPLES {
        return Err("The recording is longer than five minutes.".into());
    }
    Ok(())
}

#[cfg(feature = "voice")]
pub(crate) mod on_host {
    use std::sync::Arc;
    use std::time::Duration;

    use bytes::Bytes;
    use http_body_util::{BodyExt as _, Empty};
    use hyper::Request;
    use hyper_rustls::HttpsConnector;
    use hyper_util::client::legacy::Client;
    use hyper_util::client::legacy::connect::HttpConnector;
    use hyper_util::rt::TokioExecutor;
    use orbit_proto::*;
    use orbit_voice::catalog;
    use orbit_voice::postprocess::Cleanup;
    use orbit_voice::store::{Chunk, Fetch, Progress, Status, Store};
    use orbit_voice::stream::SessionConfig;
    use orbit_voice::whisper::{HAS_GPU_BACKEND, WhisperLoader};
    use orbit_voice::worker::{Event as VoiceEvent, Loader, Worker};

    use super::super::orchestrator::{CommandResult, Orchestrator, Outcome};

    /// Where the host keeps its speech models.
    fn store(orchestrator: &Orchestrator) -> Store {
        Store::new(orchestrator.store.dir().join("voice-models"))
    }

    fn models(store: &Store) -> Vec<HostVoiceModel> {
        catalog::MODELS
            .iter()
            .map(|m| HostVoiceModel { id: m.id.to_owned(), installed: store.status(m) == Status::Installed })
            .collect()
    }

    pub(crate) fn handle(orchestrator: &mut Orchestrator, command: VoiceCommand) -> Outcome {
        let store = store(orchestrator);
        match command {
            VoiceCommand::Models => Outcome::Ready(Ok(Reply::Voice(VoiceReply::Models(models(&store))))),
            VoiceCommand::Install { model } => {
                let Some(info) = catalog::find(&model) else {
                    return Outcome::Ready(Err(format!("“{model}” isn’t a speech model Orbit knows.")));
                };
                Outcome::Deferred(Box::pin(async move {
                    tokio::task::spawn_blocking(move || {
                        store
                            .install(info, &Https, &Progress::default())
                            .map_err(|e| format!("Couldn’t install {} on this host: {e}", info.name))?;
                        Ok(Reply::Voice(VoiceReply::Models(models(&store))))
                    })
                    .await
                    .map_err(|e| format!("The install stopped: {e}"))?
                }))
            }
            VoiceCommand::Transcribe(transcription) => {
                let Some(info) = catalog::find(&transcription.model) else {
                    return Outcome::Ready(Err(format!("“{}” isn’t a speech model Orbit knows.", transcription.model)));
                };
                let Some((model, tokenizer)) = store.paths(info) else {
                    return Outcome::Ready(Err(format!(
                        "{} isn’t installed on this host. Install it in Settings › Voice, under Transcribe with.",
                        info.name
                    )));
                };
                let loader: Arc<dyn Loader> = Arc::new(WhisperLoader { model, tokenizer, dims: info.dims, gpu: HAS_GPU_BACKEND });
                let worker = orchestrator.voice.worker.get_or_insert_with(Worker::default).clone();
                Outcome::Deferred(Box::pin(transcribe(worker, loader, *transcription)))
            }
        }
    }

    /// Runs one recording through a dictation session: Whisper's windows,
    /// silence trimming and final pass, without previews. The clean-up is
    /// the client's (its fillers, punctuation and vocabulary).
    pub(crate) async fn transcribe(worker: Worker, loader: Arc<dyn Loader>, transcription: Transcription) -> CommandResult {
        let config = SessionConfig {
            language: transcription.language,
            translate: transcription.translate,
            prompt: transcription.prompt,
            preview: false,
            cleanup: Cleanup { remove_fillers: false, tidy: false, replacements: Vec::new() },
        };
        let (mut session, events) = worker.start(loader, config);
        let mut samples = Vec::with_capacity(transcription.audio.len());
        orbit_voice::audio::i16_to_f32(&transcription.audio, &mut samples);
        session.push(samples);
        session.finish();
        while let Ok(event) = events.recv().await {
            match event {
                VoiceEvent::Final(text) => return Ok(Reply::Voice(VoiceReply::Transcript { text })),
                VoiceEvent::Failed(message) => return Err(message),
                _ => {}
            }
        }
        Err("The speech recognizer stopped before it finished.".into())
    }

    // ── Downloads ─────────────────────────────────────────────────────

    const CONNECT: Duration = Duration::from_secs(30);
    const STALL: Duration = Duration::from_secs(60);
    const MAX_REDIRECTS: usize = 5;

    type HttpsClient = Client<HttpsConnector<HttpConnector>, Empty<Bytes>>;

    fn client() -> Result<HttpsClient, String> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let https = hyper_rustls::HttpsConnectorBuilder::new()
            .with_provider_and_native_roots(provider)
            .map_err(|e| format!("Couldn’t load the system’s certificates: {e}"))?
            .https_or_http()
            .enable_http1()
            .build();
        Ok(Client::builder(TokioExecutor::new()).build(https))
    }

    /// HTTPS only; plain HTTP to this computer (tests).
    fn check_url(url: &str) -> Result<hyper::Uri, String> {
        let uri: hyper::Uri = url.parse().map_err(|_| format!("“{url}” is not a valid address."))?;
        let loopback = matches!(uri.host(), Some("127.0.0.1" | "localhost" | "[::1]" | "::1"));
        match uri.scheme_str() {
            Some("https") => Ok(uri),
            Some("http") if loopback => Ok(uri),
            _ => Err(format!("Models are only downloaded over HTTPS (got {url}).")),
        }
    }

    /// Streams `url` from byte `offset` into `sink`, following redirects
    /// (Hugging Face sends files from its CDN).
    pub(crate) async fn fetch_from(url: &str, offset: u64, sink: &mut dyn FnMut(Chunk<'_>) -> Result<(), String>) -> Result<(), String> {
        let client = client()?;
        let mut uri = check_url(url)?;
        for _ in 0..=MAX_REDIRECTS {
            let host = uri.host().unwrap_or_default().to_owned();
            let mut request = Request::get(uri.clone()).header("user-agent", concat!("Orbit/", env!("CARGO_PKG_VERSION")));
            if offset > 0 {
                request = request.header("range", format!("bytes={offset}-"));
            }
            let request = request.body(Empty::new()).map_err(|e| format!("Couldn’t build the request: {e}"))?;
            let response = tokio::time::timeout(CONNECT, client.request(request))
                .await
                .map_err(|_| format!("{host} didn’t answer within {} seconds.", CONNECT.as_secs()))?
                .map_err(|e| format!("Couldn’t reach {host}: {e}"))?;
            let status = response.status();
            if status.is_redirection() {
                let location = response
                    .headers()
                    .get("location")
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(|| format!("{host} redirected without saying where."))?;
                let next = if location.starts_with('/') {
                    format!("{}://{}{location}", uri.scheme_str().unwrap_or("https"), uri.authority().map(|a| a.as_str()).unwrap_or(""))
                } else {
                    location.to_owned()
                };
                if uri.scheme_str() == Some("https") && !next.starts_with("https://") {
                    return Err(format!("{host} redirected away from HTTPS."));
                }
                uri = check_url(&next)?;
                continue;
            }
            if !status.is_success() {
                return Err(format!("{host} answered {}.", status.as_u16()));
            }
            sink(Chunk::Start { resumed: offset > 0 && status == hyper::StatusCode::PARTIAL_CONTENT })?;
            let mut body = response.into_body();
            loop {
                let frame = match tokio::time::timeout(STALL, body.frame()).await {
                    Err(_) => return Err(format!("no data for {} seconds", STALL.as_secs())),
                    Ok(None) => return Ok(()),
                    Ok(Some(frame)) => frame.map_err(|e| format!("the connection broke: {e}"))?,
                };
                if let Ok(data) = frame.into_data() {
                    sink(Chunk::Data(&data))?;
                }
            }
        }
        Err("Too many redirects.".into())
    }

    /// The store's downloads, on the engine's runtime (called from its
    /// blocking pool).
    struct Https;

    impl Fetch for Https {
        fn fetch(&self, url: &str, offset: u64, sink: &mut dyn FnMut(Chunk<'_>) -> Result<(), String>) -> Result<(), String> {
            tokio::runtime::Handle::current().block_on(fetch_from(url, offset, sink))
        }
    }
}

#[cfg(test)]
mod tests {
    use orbit_proto::*;

    #[test]
    fn empty_and_overlong_recordings_are_refused() {
        let mut t = Transcription { model: "base.en".into(), ..Default::default() };
        assert!(super::check_recording(&t).is_err(), "nothing recorded");
        t.audio = vec![0; 16_000];
        assert!(super::check_recording(&t).is_ok());
        t.audio = vec![0; MAX_TRANSCRIBE_SAMPLES + 1];
        assert!(super::check_recording(&t).unwrap_err().contains("five minutes"));
    }

    #[cfg(feature = "voice")]
    #[test]
    fn a_recording_is_transcribed_by_the_hosts_worker() {
        use std::sync::Arc;

        use orbit_voice::engine::Engine;
        use orbit_voice::engine::fake::{FakeEngine, Utterance};
        use orbit_voice::worker::{Loader, Worker};

        struct Scripted(Arc<Utterance>);
        impl Loader for Scripted {
            fn key(&self) -> String {
                "scripted".into()
            }
            fn load(&self) -> Result<Box<dyn Engine>, String> {
                Ok(Box::new(FakeEngine::new(&self.0)))
            }
        }

        let utterance = Arc::new(Utterance::new("hello from the host", 0.3, 0.5));
        let audio = orbit_voice::audio::f32_to_i16(&utterance.audio);
        let transcription = Transcription { model: "base.en".into(), audio, ..Default::default() };
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let reply = runtime.block_on(super::on_host::transcribe(Worker::default(), Arc::new(Scripted(utterance.clone())), transcription));
        let Ok(Reply::Voice(VoiceReply::Transcript { text })) = reply else { panic!("{reply:?}") };
        assert_eq!(text.trim(), utterance.text());
    }

    #[cfg(feature = "voice")]
    #[test]
    fn model_downloads_follow_redirects_and_resume() {
        use std::io::{BufRead as _, BufReader, Write as _};
        use std::net::TcpListener;

        use orbit_voice::store::Chunk;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming().take(3) {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let path = line.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let mut from = 0usize;
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap_or(0) <= 2 {
                        break;
                    }
                    if let Some(range) = header.to_ascii_lowercase().strip_prefix("range: bytes=") {
                        from = range.trim().trim_end_matches('-').parse().unwrap_or(0);
                    }
                }
                let body = b"hello world";
                let response = if path == "/moved" {
                    "HTTP/1.1 302 Found\r\nlocation: /model\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_owned().into_bytes()
                } else if from > 0 {
                    let part = &body[from..];
                    let mut r = format!("HTTP/1.1 206 Partial Content\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", part.len()).into_bytes();
                    r.extend_from_slice(part);
                    r
                } else {
                    let mut r = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len()).into_bytes();
                    r.extend_from_slice(body);
                    r
                };
                stream.write_all(&response).unwrap();
            }
        });
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let read = |url: String, offset: u64| {
            let mut got = Vec::new();
            let mut resumed = None;
            runtime
                .block_on(super::on_host::fetch_from(&url, offset, &mut |chunk| {
                    match chunk {
                        Chunk::Start { resumed: r } => resumed = Some(r),
                        Chunk::Data(d) => got.extend_from_slice(d),
                    }
                    Ok(())
                }))
                .unwrap();
            (String::from_utf8(got).unwrap(), resumed)
        };
        assert_eq!(read(format!("{base}/moved"), 0), ("hello world".to_owned(), Some(false)), "redirect followed");
        assert_eq!(read(format!("{base}/model"), 6), ("world".to_owned(), Some(true)), "resumed from the offset");
        let refused = runtime.block_on(super::on_host::fetch_from("http://example.com/m", 0, &mut |_| Ok(())));
        assert!(refused.unwrap_err().contains("HTTPS"));
    }
}
