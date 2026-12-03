//! Decodes a real clip with the system's decoder.
//!
//! `fixtures/clip.mp4` is a one-second 64×48 H.264 test pattern at 10
//! frames a second with a 440 Hz AAC tone, made for these tests with
//! `ffmpeg -f lavfi -i testsrc2=size=64x48:rate=10:duration=1 -f lavfi -i
//! sine=frequency=440:duration=1 -c:v libx264 -profile:v baseline -c:a aac`.
//!
//! The test has its own `main` (`harness = false`): AVPlayer belongs to the
//! main thread, and its state moves on as the main run loop turns.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use orbit_video::{Frame, Player, Source, State};

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/clip.mp4")
}

/// Lets the main run loop turn for `for_`.
fn spin(for_: Duration) {
    #[cfg(target_os = "macos")]
    {
        use objc2_foundation::{NSDate, NSRunLoop};
        let until = NSDate::dateWithTimeIntervalSinceNow(for_.as_secs_f64());
        NSRunLoop::currentRunLoop().runUntilDate(&until);
    }
    #[cfg(not(target_os = "macos"))]
    std::thread::sleep(for_);
}

/// Spins until `done` says yes, or panics after `limit`.
fn wait<T>(what: &str, limit: Duration, mut done: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(value) = done() {
            return value;
        }
        assert!(start.elapsed() < limit, "timed out waiting for {what}");
        spin(Duration::from_millis(10));
    }
}

/// The average blue, green, red of a frame.
fn average(frame: &Frame) -> [u32; 3] {
    let n = (frame.width() * frame.height()) as u64;
    let mut sum = [0u64; 3];
    for px in frame.bgra().as_chunks::<4>().0 {
        for c in 0..3 {
            sum[c] += u64::from(px[c]);
        }
    }
    sum.map(|s| (s / n) as u32)
}

fn decodes_the_clip() {
    let player = Player::open(Source::File(fixture())).expect("open");
    let woken = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let w = woken.clone();
    player.on_frame(move || {
        w.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    });

    // The header: length and size.
    wait("the header", Duration::from_secs(10), || (player.state() != State::Loading).then_some(()));
    assert_eq!(player.state(), State::Paused);
    let length = player.duration().expect("duration");
    assert!((length.as_secs_f64() - 1.0).abs() < 0.1, "length {length:?}");
    assert_eq!(player.size(), Some((64, 48)));

    // The poster arrives without playing.
    let poster = wait("the poster", Duration::from_secs(10), || player.take_frame());
    assert_eq!((poster.width(), poster.height()), (64, 48));
    assert_eq!(poster.bgra().len(), 64 * 48 * 4);
    assert!(poster.bgra().as_chunks::<4>().0.iter().all(|px| px[3] == 255), "opaque");
    assert!(average(&poster).iter().any(|c| *c > 16), "not black: {:?}", average(&poster));
    assert!(woken.load(std::sync::atomic::Ordering::Relaxed) >= 1);

    // Seeking while paused shows the frame there (the pattern moves).
    player.seek(Duration::from_millis(700));
    let later = wait("the frame after seeking", Duration::from_secs(10), || player.take_frame());
    assert!(later.time() >= Duration::from_millis(600), "frame at {:?}", later.time());
    assert_ne!(later.bgra(), poster.bgra(), "a different picture");
    assert!((player.position().as_secs_f64() - 0.7).abs() < 0.05, "position {:?}", player.position());

    // Playing runs to the end, with frames on the way.
    player.set_muted(true);
    player.set_volume(0.5);
    player.seek(Duration::ZERO);
    player.play();
    let mut frames = 0;
    wait("the end", Duration::from_secs(10), || {
        if player.take_frame().is_some() {
            frames += 1;
        }
        (player.state() == State::Ended).then_some(())
    });
    assert!(frames >= 3, "{frames} frames while playing");
    assert!(player.position() >= Duration::from_millis(900), "position {:?}", player.position());

    // Play once ended starts over.
    player.play();
    wait("playing again", Duration::from_secs(5), || matches!(player.state(), State::Playing | State::Buffering).then_some(()));
    assert!(player.position() < Duration::from_millis(900), "position {:?}", player.position());
    player.pause();
    wait("the pause", Duration::from_secs(5), || (player.state() == State::Paused).then_some(()));
    drop(player);
}

fn a_missing_or_broken_file_fails() {
    assert!(Player::open(Source::File("/nonexistent/clip.mp4".into())).is_err());
    let dir = std::env::temp_dir().join(format!("orbit-video-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let broken = dir.join("broken.mp4");
    std::fs::write(&broken, b"not a video at all").unwrap();
    let player = Player::open(Source::File(broken)).expect("opens, then fails");
    let state = wait("the failure", Duration::from_secs(10), || match player.state() {
        State::Failed(why) => Some(why),
        _ => None,
    });
    assert!(!state.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

fn opening_off_the_main_thread_is_refused() {
    let result = std::thread::spawn(|| Player::open(Source::File(fixture())).err()).join().unwrap();
    assert_eq!(result, Some(orbit_video::Error::WrongThread));
}

fn main() {
    if !orbit_video::available() {
        println!("no video backend in this build: skipped");
        return;
    }
    let tests: [(&str, fn()); 3] = [
        ("decodes_the_clip", decodes_the_clip),
        ("a_missing_or_broken_file_fails", a_missing_or_broken_file_fails),
        ("opening_off_the_main_thread_is_refused", opening_off_the_main_thread_is_refused),
    ];
    for (name, test) in tests {
        if cfg!(not(target_os = "macos")) && name == "opening_off_the_main_thread_is_refused" {
            continue;
        }
        print!("test {name} ... ");
        test();
        println!("ok");
    }
}
