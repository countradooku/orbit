// The functions Orbit's iOS extensions call (Notification Service
// Extension, Live Activity and widget views). Implemented in Rust
// (crates/orbit-push-shim); every returned string is freed with
// orbit_push_free.
#ifndef ORBIT_PUSH_H
#define ORBIT_PUSH_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// Opens a notice sealed for `device` with `key` (URL-safe base64) and
// returns the JSON to show (title, subtitle, body, category, group,
// actions, live, glance), or {"error": "..."}.
char *orbit_push_open(const char *key, const char *device, const char *host, const char *blob);

// The sealed answer for pressing `action` ("allow", "deny", "option:N",
// "reply" with `reply` text) on request `request` of `thread`, to post to
// the device's mailbox; NULL when the button answers nothing.
char *orbit_push_answer(const char *key, const char *device, uint64_t thread, uint64_t request, const char *action, const char *reply);

// A fresh key for a host (URL-safe base64), or NULL.
char *orbit_push_new_key(void);

void orbit_push_free(char *ptr);

#ifdef __cplusplus
}
#endif

#endif
