# Orbit mobile

Orbit's phone and tablet app: a [Native Shell](https://nsh.dev) app written in Rust on the client core
`crates/orbit-mobile`. Architecture, building, the demo host and tests: [docs/MOBILE.md](../../docs/MOBILE.md).

```sh
nsh run --target ios         # the iOS simulator
nsh run --target android     # an emulator or device
nsh run                      # this machine's desktop backend
nsh test                     # cargo test (headless, against a real host in process), then App.test.tsx
nsh package --target ios-simulator   # or ios, android
```
