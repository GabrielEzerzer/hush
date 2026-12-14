# hush

hush keeps every project's secrets in one encrypted vault outside your repos and hands them to your apps when they start, so no `.env` file sits in a repo and an AI coding agent can run your app without seeing a value.

> hush is a personal project. It has not been audited or had a professional security review, so don't rely on it for high-stakes secrets. It comes with no warranty; see the licence files and [what hush does not protect against](#what-hush-does-not-protect-against).

![A terminal session: hush init, a secret piped in from a file, hush list, hush run passing the secret to an app, and hush get refused inside an AI agent's shell](docs-assets/demo.gif)

## Features

- **One vault for every project.** Each project has its own environments, such as `dev` and `prod`. A repo commits a one-line `hush.toml` that names its project, so every checkout and worktree finds the same secrets.
- **No `.env` files.** `hush run -- npm run dev` starts the app with its secrets as environment variables. `hush import .env.local` moves an existing file into the vault.
- **Safe with coding agents.** An agent can list names, run the app and copy a value without seeing it. In Claude Code's shells hush refuses to print values.
- **A guard on production.** The `hush` command won't read an environment whose name starts with `prod` unless you pass `--allow-prod`, so a test or seed script can't pick up production credentials by accident.
- **A clipboard that cleans up.** `hush copy` keeps the value out of clipboard history and clears it after 30 s.
- **A desktop window.** Ctrl+Alt+H opens a search over every project and secret, where you can show, copy or add a value without a terminal.
- **Windows, macOS and Linux.** The key lives in the OS keychain, and a recovery key restores it on a new machine.

## Desktop window

![The hush window: recent projects as tiles, a search for "stri" that completes to STRIPE_SECRET_KEY in web-shop, and the web-shop dev secrets with show and copy buttons](docs-assets/gui.gif)

The window stays resident and costs almost nothing until you call it. Measured on Windows, release build:

| | `hush-gui` |
|---|---:|
| Hotkey to window | 41 ms |
| Memory while hidden | 1.0 MB |
| Memory while shown | about 5 MB |
| CPU while hidden | 0% |
| Size of `hush-gui.exe` | 1.5 MB |

Each time the window hides, it drops the vault key and every value it decrypted. [docs/desktop-window.md](docs/desktop-window.md) covers the shortcuts, the settings and how these numbers were measured.

## Install

Download the archive for your platform from the [Releases page](https://github.com/GabrielEzerzer/hush/releases), unpack it, and put `hush` on your `PATH`. Releases after v0.1.0 also hold `hush-gui`; keep it beside `hush`. Or build both with Cargo (Rust 1.89 or newer):

```sh
cargo install --git https://github.com/GabrielEzerzer/hush --locked --features gui
```

Leave out `--features gui` for the command line only. [docs/install.md](docs/install.md) covers checksums, building from source and each platform's status.

## Quickstart

```sh
hush setup                    # creates the vault and a key in the OS keychain
hush recovery-key             # save the key it prints in your password manager
cd my-app
hush init                     # links the repo to the vault; commit the hush.toml it writes
hush set STRIPE_KEY           # prompts for the value without echoing it
hush run -- npm run dev       # starts the app with its secrets
```

## How it works

- Each project and environment is one file in the vault folder, encrypted with XChaCha20-Poly1305 under a random 256-bit key. The key lives in Windows Credential Manager, the macOS Keychain or the Linux Secret Service, never next to the vault.
- `hush run` decrypts one environment and passes its values to the program as environment variables, so they are never written to disk.
- `hush set` reads a value from a hidden prompt or from stdin, never from the command line, so values stay out of shell history and process listings.

## Limits

The desktop window has only been run on Windows, and the macOS Keychain code has not been tried on a real Mac.

### What hush does not protect against

- Malware running as your user. It can ask the keychain for the key, as hush does.
- The app itself. Once `hush run` starts a program, that program has the values in its environment and can print or log them, as it could with a `.env` file.
- Anyone who reads the output of `hush get` or `hush export`.
- Programs that read the clipboard while `hush copy` holds a value, and wherever the value is pasted in those 30 s. Clipboard history tools that ignore its "don't record this" markers keep their own copy.
- Copies the desktop window's UI library makes of text it draws and of what is typed into a field. They are freed without being zeroised ([#33](https://github.com/GabrielEzerzer/hush/issues/33)).
- Rollback or deletion of a file. Each environment file is checked on its own, so restoring an older copy of an environment file, or deleting it, is not detected. An older copy decrypts and its old values are used.

## Machines without a keychain

Servers, containers, WSL and CI usually have no keychain. There, set `HUSH_KEY` to the vault key (the recovery key, or 64 hex digits), and `HUSH_HOME` to the vault folder if it isn't in the default place. While `HUSH_KEY` is set, hush never touches the OS keychain. [docs/install.md](docs/install.md#machines-without-a-keychain) has the details.

## Docs

- [Using hush](docs/commands.md): projects, every command and flag, and environments.
- [The desktop window](docs/desktop-window.md): shortcuts, settings, starting at login, and the measurements.
- [Coding agents](docs/agents.md): what an agent may run, and the rules to give it.
- [Installing and setting up](docs/install.md): platforms, first-time setup and moving to a new machine.
- [How secrets are protected](docs/security.md), and [SECURITY.md](SECURITY.md) to report a vulnerability.
- [Developing hush](docs/development.md): building, testing and linting.

## Licence

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.
