# Managed policy

A managed policy lets an administrator cap what agents may do without asking, for every user of one computer. The Orbit engine reads it when it starts and enforces it for every client: the desktop app, `orbit` on the command line, and remote clients.

## Where the policy goes

| OS | Policy file (writable by administrators only) |
|---|---|
| macOS | `/Library/Application Support/Orbit/policy.json` |
| Windows | `%ProgramFiles%\Orbit\policy.json` |
| Linux and others | `/etc/orbit/policy.json` |

`ORBIT_POLICY_FILE` names another file instead, for trying a policy before deploying it. Restart Orbit (or its background service) after changing the policy.

## Write a policy

```json
{
  "schemaVersion": 1,
  "organization": "Example Corp",
  "supportUrl": "https://it.example.com/orbit",
  "limits": { "maxAccess": "auto-edit" }
}
```

* `schemaVersion` (1) and `organization` are required. The organization's name is shown wherever the policy limits something, and `supportUrl` becomes an "Ask for an exception" link in the access menu.
* `limits.maxAccess` is the most an agent may do without asking: `readonly`, `ask`, `auto-edit`, `auto` or `full`. T3 Code policies work as they are: `limits.maxRuntimeMode` (`approval-required`, `auto-accept-edits`, `auto`, `full-access`) is read the same way, and their `settings` block is accepted and ignored.
* Unknown keys at the top level make the policy unreadable, so a policy written for a newer Orbit doesn't silently grant more than it meant.

## What it does

* A thread can't be set above the ceiling: the engine refuses, naming the organization. Levels above it show disabled in the composer's access menu, and `Ctrl+Shift+Y` (`Cmd` on macOS) steps only through the allowed ones.
* The default for new threads is lowered to the ceiling.
* A thread set above it before the policy arrived is lowered before its next turn, and no agent is ever started above it.
* A policy file that exists but can't be read (bad JSON, a newer schema, an unknown level) caps every thread at **Ask first** until it is fixed, and the access menu says why.

Clients read the policy in force from the provider extras (`ProvidersCommand::State`, `ProvidersState::policy`).
