// The Rust root tested from TypeScript: `nsh test` runs `cargo test` (the
// headless tests against a real host in tests/app.rs), then this file in a
// headless runner it builds with the crate; `open(".")` starts the root.
import { expect, open, test } from "nsh/test";

test("a first launch asks to pair with a computer", async () => {
  const app = await open(".");
  expect(app.texts()).toContain("Pair with a computer");
  expect(app.texts()).toContain("Address or pairing link");
});

test("a pasted pairing link starts pairing with its own code", async () => {
  const app = await open(".");
  await app.type("id:pair-address", "orbit://pair?host=127.0.0.1:7841&code=WXYZ-2345");
  await app.press("Pair");
  expect(app.texts()).toContain("Reaching the computer…");
});
