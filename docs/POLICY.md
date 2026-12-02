# Managed policy

A managed policy lets an administrator give everyone who uses Orbit on a computer defaults, locked settings and an access ceiling (the most agents may do without asking). The Orbit engine reads it when it starts and enforces it for every client: the desktop app, `orbit` on the command line, and remote clients.

## Where the policy goes

One JSON file, writable by administrators only:

| OS | Policy file |
|---|---|
| macOS | `/Library/Application Support/Orbit/policy.json` |
| Windows | `%ProgramFiles%\Orbit\policy.json` (access ceiling), `%ProgramData%\Orbit\policy.json` (settings) |
| Linux and others | `/etc/orbit/policy.json` |

For trying a policy before deploying it, `ORBIT_POLICY_FILE=<file>` points the access ceiling at another file and `ORBIT_POLICY=<file>` points the managed settings at another file; set both to the same file. Restart Orbit (or its background service) after changing the policy.

## Write a policy

```json
{
  "schemaVersion": 1,
  "organization": "Example Corp",
  "supportUrl": "https://it.example.com/orbit",
  "settings": {
    "agents.default_access": { "value": "ask", "locked": true },
    "sessions.keep_awake": { "value": false, "locked": true },
    "activity": { "value": "battery-saver" }
  },
  "limits": { "maxAccess": "auto-edit" }
}
```

* `schemaVersion` (1) and `organization` are required. The organization's name is shown wherever the policy limits something, and `supportUrl` becomes an "Ask for an exception" link in the access menu.
* `settings` maps a settings path to a value. `"locked": true` enforces it: Settings shows the row with a lock ("Set by Example Corp’s policy") and the engine puts the value back whatever a client sends. Without `locked`, it is a default: it applies while the user still has Orbit's own value, and the user can change it.
* `limits.maxAccess` is the most an agent may do without asking: `readonly`, `ask`, `auto-edit`, `auto` or `full`. T3 Code policies work as they are: `limits.maxRuntimeMode` (`approval-required`, `auto-accept-edits`, `auto`, `full-access`) is read the same way.
* Unknown keys at the top level make the access ceiling unreadable, so a policy written for a newer Orbit doesn't silently grant more than it meant.
* `orbit policy settings` lists every path a policy can manage, with Orbit's default.

Don't put secrets in a policy: every user of the computer can read it.

## What it does

* A thread can't be set above the ceiling: the engine refuses, naming the organization. Levels above it show disabled in the composer's access menu, and `Ctrl+Shift+Y` (`Cmd` on macOS) steps only through the allowed ones.
* A thread created or switched above the ceiling is lowered to it, and so is the default for new threads.
* A thread set above it before the policy arrived is lowered before its next turn, and no agent is ever started above it.
* Locked settings are put back on every settings update; defaults are seeded where the user still has Orbit's own value.

Clients read the access ceiling in force from the provider extras (`ProvidersCommand::State`, `ProvidersState::policy`), and the managed settings with `Command::Policy`.

## Checking and inspecting

* `orbit policy check policy.json` reads a file the way the engine will, without a running Orbit, and exits non-zero when anything is wrong.
* `orbit policy show` asks the running engine what it applies, and what it could not.

## When something is wrong

A bad policy never stops Orbit from starting.

* A policy file that exists but can't be read as an access ceiling (bad JSON, a newer schema, an unknown level) caps every thread at **Ask first** until it is fixed, and the access menu says why.
* For managed settings, a file that is not a policy at all (not JSON, no organization, a newer schema) is not applied; an entry Orbit can't use (an unknown setting or limit, a value of the wrong kind) is skipped while the rest applies. Either way the reason is logged, listed by `orbit policy show`, and shown at the top of every Settings page.
