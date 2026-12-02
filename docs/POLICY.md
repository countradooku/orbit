# Managed policy

A managed policy lets an administrator give everyone who uses Orbit on a computer defaults, locked settings and an access ceiling. The engine reads it when it starts and applies it to every client of that engine: the desktop app, `orbit` and remote clients alike.

## Where it goes

One JSON file, writable by administrators only:

| System  | File |
| ------- | ---- |
| macOS   | `/Library/Application Support/Orbit/policy.json` |
| Windows | `%ProgramData%\Orbit\policy.json` |
| Linux   | `/etc/orbit/policy.json` |

`ORBIT_POLICY=<file>` points one engine at another file (for trying a policy out). Restart Orbit after changing it.

## What it holds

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

* `schemaVersion` (1) and `organization` are required.
* `settings` maps a settings path to a value. `"locked": true` enforces it: Settings shows the row with a lock ("Set by Example Corp’s policy") and the engine puts the value back whatever a client sends. Without `locked`, it is a default: it applies while the user still has Orbit's own value, and the user can change it.
* `limits.maxAccess` (`readonly`, `ask`, `auto-edit`, `full`) is the most access any thread may have. A thread created or switched above it is lowered to it, and so is the access new threads start with.
* `orbit policy settings` lists every path a policy can manage, with Orbit's default.

Don't put secrets in a policy: every user of the computer can read it.

## Checking and inspecting

* `orbit policy check policy.json` reads a file the way the engine will, without a running Orbit, and exits non-zero when anything is wrong.
* `orbit policy show` asks the running engine what it applies, and what it could not.

## When something is wrong

Unlike T3 Code, a bad policy never stops Orbit from starting. A file that is not a policy at all (not JSON, no organization, a newer schema) is not applied; an entry Orbit can't use (an unknown setting or limit, a value of the wrong kind) is skipped while the rest applies. Either way the reason is logged, listed by `orbit policy show`, and shown at the top of every Settings page.
