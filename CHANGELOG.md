# v0.1.0-alpha.3
> [!WARNING]
> This version is not production-ready.

New:
- Add `AGENTS.md` for all AI
- Introducing new protocol model
- Add timer in `depot`
- Add `stream`/`datagram` driver
- Introducing plugin system, along with ABI framework and Host API services
- Introducing `xtask` build crate

Fix:
- `stream` will not loop when buf is 0
- `set_nonblocking` will be correctly executed before listening
- Fix errors in doc

Optimization:
- `COMMIT_ID` and `BRANCH` will be replaced by `UNKNOWN` if build script cannot access repo

Refactor:
- Refactor `logger`

Removal:
- Remove `pod`
- Remove `ipc` crate

Misc:
- Clean legacy files
- Remove unused dependencies

# v0.1.0-alpha.2
> [!WARNING]
> This version is not production-ready.

New:
- Support graceful shutdown
- Support system service component(only on Windows)
- Support forcible shutdown
- Add `ipc` crate, providing IPC ability
- Introduce `Pod` concept, a minimal operational unit
- One `Pod` can listen more than one address
- Implement a new processing model of `datagram`
- Add `list` subcommand which could print currently running pods
- Add `COMPILE_TIME` constant in `constants` crate
- Add support for `echo` protocol based on UDP transport
- Integrate `xtask` build tool into project

Fix:
- Change unreasonable method signature of `Protocol`
- Change `datagram` processing logic

# v0.1.0-alpha.1
The initial unstable version