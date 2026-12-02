//! Driving an installed Chromium browser over the DevTools Protocol, with
//! no UI toolkit: the protocol over `--remote-debugging-pipe` ([`cdp`]),
//! finding the browser ([`discover`]) and starting it on the pipe
//! ([`pipe`], Linux and macOS).
//!
//! The preview browser (`orbit-browser`) draws its pages in the window with
//! these; the host (`orbit-core`) runs headless pages for remote clients.

pub mod cdp;
pub mod discover;
#[cfg(unix)]
pub mod pipe;
