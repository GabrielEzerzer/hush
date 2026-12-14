# hush

> **Read this first.** hush is a personal project. It has not been audited and has not had a professional security review. Don't rely on it for high-stakes secrets. It comes with no warranty of any kind; see the licence files. The section [What hush does not protect against](#what-hush-does-not-protect-against) lists known limits.

hush keeps every project's secrets in one encrypted vault that lives outside all repos. Each project has its own space in the vault, split into environments such as `dev` and `prod`. Apps get their secrets when they start, through `hush run`, so no file with real values ever sits in a repo.

![A terminal session: hush init, a secret piped in from a file, hush list, hush run passing the secret to an app, and hush get refused inside an AI agent's shell](docs-assets/demo.gif)

The demo uses a throwaway vault and fake values. [`docs-assets/demo.tape`](docs-assets/demo.tape) records it with [vhs](https://github.com/charmbracelet/vhs).

## Platform status

| Platform | Key storage | Status |
|---|---|---|
| Windows | Windows Credential Manager | Tested; this is the platform hush is used on |
| macOS | Keychain | Built and tested in CI, but the Keychain code has not been tried on a real Mac |
| Linux | Secret Service (GNOME Keyring, KWallet) | Tested in CI against GNOME Keyring. Headless machines, WSL and containers usually have no Secret Service; set `HUSH_KEY` there |

The desktop window, `hush-gui`, has been tried interactively on Windows. CI builds and tests its code on all three platforms.

The tests run on all three in CI. They use `HUSH_KEY`, so they never touch a keychain, except one Linux check that stores, reuses and recovers the key through a throwaway GNOME Keyring.

## Install

**Prebuilt binaries.** Download the archive for your platform from the [Releases page](https://github.com/GabrielEzerzer/hush/releases), unpack it, and put `hush` (`hush.exe` on Windows) somewhere on your `PATH`. To use the desktop window, keep `hush-gui` beside `hush` when you unpack an archive that includes both. Each release has a `SHA256SUMS` file to check the download against.

**With Cargo.** hush is not on crates.io yet, so install it straight from this repo. The command it installs is `hush`.

```sh
cargo install --git https://github.com/GabrielEzerzer/hush --locked
```

**From source.** You need Rust 1.89 or newer. On Linux you also need a C compiler, which builds the bundled D-Bus library hush uses to reach the Secret Service.

```sh
git clone https://github.com/GabrielEzerzer/hush
cd hush
cargo install --path .        # puts hush in ~/.cargo/bin
```

## First-time setup

```sh
hush setup
hush recovery-key             # save the key it prints in your password manager
```

`hush setup` creates the vault at `%APPDATA%\hush` (macOS: `~/Library/Application Support/hush`, Linux: `~/.local/share/hush`) and a random 256-bit key, which it stores in Windows Credential Manager (macOS: Keychain, Linux: the Secret Service, such as GNOME Keyring or KWallet). Without the recovery key, losing the keychain entry means losing every secret, so save it before you store anything.

On Linux, hush needs a desktop session with a running keyring. Without one, `hush setup` stops with an error that points to [Machines without a keychain](#machines-without-a-keychain). If the keyring is locked or has no default collection, hush asks you to unlock or create one, or to set `HUSH_KEY`.

## Using it in a project

```sh
cd my-app
hush init                     # writes hush.toml, creates the project in the vault, adds .env patterns to .gitignore
hush set STRIPE_KEY           # prompts for the value without echoing it
hush import .env.local        # or move an existing .env file in, then delete the file
hush run -- npm run dev       # starts the app with the secrets in its environment
```

Commit `hush.toml`. It only names the vault project (`project = "my-app"`), and it is how every checkout and worktree of the repo finds its secrets. hush looks for it in the current folder and every folder above it, up to the repo root (the first folder that holds `.git`), so a stray `hush.toml` above the repo is ignored.

Point the scripts that need secrets at `hush run` so nobody has to remember it:

```json
"scripts": {
  "dev": "hush run -- next dev",
  "build": "next build",
  "test": "vitest"
}
```

Only `dev` and scripts that need secrets go through `hush run`. Keep `build`, and tests that need no secrets, as plain commands, so CI, Vercel and cloud sandboxes, which have no vault, can still run them.

Any program works the same way: `hush run -- python main.py`, `hush run -- cargo run`, `hush run -- supabase start`. The app reads its secrets from environment variables as it already does. A value in the vault takes precedence over a variable of the same name already set in the shell. The program's exit code is passed back, and Ctrl+C reaches the program, which decides when to stop. On macOS and Linux, hush replaces itself with the program, so the program keeps hush's process ID and gets every signal sent to it. On Windows, `hush run` finds `.cmd` and `.bat` shims on `PATH`, so `npm`, `npx` and `pnpm` work by name. If `HUSH_KEY` is set in the shell, `hush run` removes it from the program's environment, since the program never needs the vault key.

## Commands

| Command | What it does |
|---|---|
| `hush setup [--recover]` | Create the vault and key, or restore the key on a new machine |
| `hush recovery-key` | Show the key's recovery form (interactive terminal only) |
| `hush init [name]` | Link the current repo to a vault project |
| `hush project list` | List projects and the environments that hold secrets |
| `hush project create <name>` | Create an empty project |
| `hush project delete <name>` | Delete a project and its secrets, after you type its name |
| `hush set NAME` | Store a secret. The value comes from a hidden prompt or from stdin, never from the command line |
| `hush get NAME` | Print one value. When the output is piped, as in `hush get KEY \| vercel env add KEY production`, it has no trailing newline; in a terminal it does |
| `hush copy NAME` | Put one value on the clipboard without printing it. It is cleared after 30 s, unless something else was copied since. If the background helper is stopped before then, the value stays on the clipboard |
| `hush list` | List secret names, never values |
| `hush rm NAME` | Remove a secret |
| `hush import FILE` | Copy every variable in a `.env` file into the vault |
| `hush export [--format dotenv\|json]` | Print every secret, for copying into a hosting platform's settings |
| `hush run -- CMD...` | Run a command with the secrets in its environment |

Every command takes `-p/--project` (default: the project in `hush.toml`) and `-e/--env` (default: `dev`). `HUSH_PROJECT` and `HUSH_ENV` set the same things. `hush init` is the exception: it ignores `HUSH_PROJECT`, so a value left over from another repo can't link this one to the wrong project. Pass the name, as in `hush init NAME` or `hush init -p NAME`.

Without a name, `hush init` uses the main checkout's folder name in lowercase, so running it in a worktree such as `web-app-fix-x` still picks `web-app`. In a subfolder such as `app/` it gives that app its own project, `web-app-app`.

To pipe a value in, for example from a script: `printf '%s' "$VALUE" | hush set NAME`. One trailing newline (or CRLF) is removed. An empty value is refused and the stored secret stays as it was.

`hush copy` returns as soon as the value is on the clipboard; a small background copy of hush clears it 30 s later if the clipboard still holds that value, so anything you copy in the meantime is left alone. On Windows the value is marked to stay out of clipboard history, the cloud clipboard and clipboard monitors; on macOS it carries the `org.nspasteboard.ConcealedType` marker that clipboard managers honour. On Linux it carries the `x-kde-passwordManagerHint` marker that KDE's Klipper honours, and it needs an X11 display (on Wayland this requires XWayland); without a display it fails with an error. The clearing is done by that background helper: if it is stopped before the 30 s are up, for example by logging out or killing it, the value stays on the clipboard.

`get`, `run` and `copy` record when each secret was last used, in `usage.hush` in the vault folder, encrypted like the secrets. It holds times, never values.

Secret names that differ only in case, such as `db_url` and `DB_URL`, are refused in one environment, because Windows treats them as one variable.

`hush import` refuses a file that holds a `$` outside single quotes, unless it is escaped as `\$` or sits in a comment. Dotenv parsers replace `$NAME` and `${NAME}` with variables from the environment, so such a file could copy `HUSH_KEY` or a shell token into a stored value. As a second safeguard, `hush import` empties its own environment before it parses the file, so a `$` the check misses has nothing to copy. The error names the line; single-quote the value or escape the `$`, then import again. Nothing is written until the whole file passes. Parse errors name the file and line but never show the line's content, since it may hold a value. A UTF-8 byte order mark at the start of the file, which some Windows editors add, is ignored.

## Desktop window

`hush-gui` is an optional small window for finding, showing, copying and adding secrets without a terminal. It uses the same vault and key as `hush`, including `HUSH_HOME` and `HUSH_KEY`. Build it with the `gui` feature, and keep `hush` in the same folder, because copying goes through it:

```sh
cargo install --path . --features gui    # installs hush and hush-gui
```

It keeps running in the background. Ctrl+Alt+H shows or hides it from anywhere, and Esc or clicking elsewhere hides it. Starting `hush-gui` again shows the running window instead of opening a second one; `hush-gui --hidden` starts it without showing it.

The three most recently used projects appear as tiles. Other projects appear below them. Type to search project and secret names. Tab accepts the grey completion, Up and Down move the selection, and Enter opens it. A matching secret shows its project and the environment that will open. When a key exists in several environments, the window prefers `dev`.

In a project, choose an environment above the list of names. The eye shows or hides a value. The copy button runs `hush copy` and briefly shows a check mark on success. The same 30-second clipboard clearing applies.

Choose **+** to add a secret. Search for a project or type a new name, then select it with the arrow keys and Enter or click the row. The dice generates a random 16-character value using letters, digits and symbols safe in shells and `.env` files. The large **+** saves to `dev` and creates the project if needed.

Open **…** in the search bar to choose Desktop (480 × 540) or Compact (400 × 460) and a dark or light theme. Smaller screens start in Compact. The window remembers these display choices on this machine in `hush-gui/display.json` in the local settings folder, separate from the vault.

Each time the window hides, it drops the vault key and every value it decrypted, and reads the vault again when it is shown. It is meant for a person at the screen: it shows `prod` environments without `--allow-prod`, and the `CLAUDECODE` refusals don't apply to it.

To start it at login:

- **Windows.** Press Win+R, open `shell:startup`, and create a shortcut there to `hush-gui.exe` with `--hidden` after the path in the shortcut's target.
- **macOS.** Add `hush-gui` under System Settings > General > Login Items, or start `hush-gui --hidden` from a LaunchAgent.
- **Linux.** Create `~/.config/autostart/hush-gui.desktop` with `[Desktop Entry]`, `Type=Application`, `Name=hush` and `Exec=hush-gui --hidden`. The window and clipboard require X11 or XWayland. Native Wayland cannot hide and refocus this window. Under XWayland the hotkey may only work while an X11 window has focus.

The window has only been run on Windows; on macOS and Linux it is untested.

## Environments

Each project has as many environments as you need. `dev` is the default. Give production environments a name that starts with `prod`, such as `prod`, `production` or `prod-eu`: hush refuses to read any environment whose name starts with `prod` (`get`, `export`, `run`) unless you pass `--allow-prod`, so a test or seed script can't pick up production credentials by accident. Listing names and storing values in them needs no flag.

## How secrets are protected

- **At rest.** Each project and environment is one file, `projects/<project>/<env>.hush`, encrypted with XChaCha20-Poly1305 under the vault key. Secret names and values are both inside the encrypted part. Project and environment names are folder and file names, so they are visible.
- **The key** is random and lives in the OS keychain, not next to the vault. Copying the vault folder without the key gives an attacker nothing they can read.
- **Tampering.** A modified file fails to decrypt. Each file is bound to its project and environment, so a file copied over another project's or another environment's file is rejected rather than read.
- **Writes** take a per-project lock and replace the file through a rename, so concurrent `hush set` calls don't lose each other's changes and a crash never leaves a half-written file. A wrong key or a damaged file stops the write before anything changes.
- **Command lines.** `hush set` never takes the value as an argument, so values don't end up in shell history or process listings.

### What hush does not protect against

- Malware running as your user. It can ask the keychain for the key, as hush does.
- The app itself. Once `hush run` starts a program, that program has the values in its environment and can print or log them, as it could with a `.env` file.
- Anyone who reads the output of `hush get` or `hush export`.
- Programs that read the clipboard while `hush copy` holds a value, and wherever the value is pasted in those 30 s. Clipboard history tools that ignore the markers above keep their own copy.
- Copies the desktop window's UI library makes of text it draws and of what is typed into a field. They are freed without being zeroised ([#33](https://github.com/GabrielEzerzer/hush/issues/33)).
- Rollback or deletion of a file. Each environment file is checked on its own, so restoring an older copy of an environment file, or deleting it, is not detected. An older copy decrypts and its old values are used.

## Rules for AI agents

hush is built so a coding agent can work in a repo that uses secrets without ever seeing them. When an agent runs a command, its output goes into the model's context and is sent to the model provider. So agents may use `hush init`, `hush list`, `hush import`, `hush run`, `hush copy`, and `hush set` with the value piped in from a file the user provided, but they must never see a value. Put these rules in your agent's instructions file (for example `CLAUDE.md` or `AGENTS.md`):

- Use a secret through `hush run -- CMD`, which hands it to the program, never by printing it.
- To fill a password field in a browser, click the field first, then run `hush copy NAME`, then paste as the very next action, so the 30 s don't run out and the paste can't pick up something the user copied since. Paste only into a field the page shows as masked (dots or asterisks); in a plain-text field the value would appear in the next page snapshot or screenshot.
- Never read the clipboard, and never run a program through `hush run` that prints its environment.

hush enforces part of this itself. When `CLAUDECODE` is set to a non-empty value, as it is in every shell Claude Code starts, hush refuses `get`, `export`, `recovery-key` and `--allow-prod`. `run` and `copy` stay allowed, since neither shows a value. Other agents don't set `CLAUDECODE`; to get the same refusals with them, set `CLAUDECODE=1` in the environment the agent's shell starts with.

This guards against accidents, not against an agent working around it: it can't stop `hush run` from starting a program that prints its environment, or an agent from reading the clipboard after `hush copy`. These rules depend on the agent cooperating. An agent's shell runs as your user, and any process running as your user can read the vault key from the OS keychain and decrypt the vault itself. [SECURITY.md](SECURITY.md#threat-model-for-ai-agents) sets out what an agent can and can't see.

## A new machine

Copy the vault folder (`%APPDATA%\hush`, `~/Library/Application Support/hush` or `~/.local/share/hush`, or `HUSH_HOME` if you set it) across, install hush, and run `hush setup --recover`, which asks for the recovery key and puts it in the new machine's keychain.

## Machines without a keychain

On a Linux server or container, in WSL, in CI or in a cloud sandbox there is usually no keychain: on Linux hush uses the Secret Service, which needs a D-Bus session and a keyring daemon such as GNOME Keyring or KWallet. There, set `HUSH_KEY` to the vault key (the recovery key, or 64 hex digits) and, if the vault is not in the default place (`~/.local/share/hush` on Linux), `HUSH_HOME` to the vault folder. While `HUSH_KEY` is set, hush never reads or writes the OS keychain. To start a new vault on such a machine:

```sh
export HUSH_KEY="$(openssl rand -hex 32)"   # keep this value somewhere safe, such as a password manager
hush setup
```

How you keep `HUSH_KEY` out of shell history and other users' reach is up to you; anyone who has it can decrypt the vault.

For hosted apps such as Vercel, the platform keeps its own copy of the production values: run `hush export -e prod --allow-prod` in your own terminal and paste the values into the platform's settings.

## Development

```sh
cargo test                    # unit tests and end-to-end tests against the built binary
cargo test --features gui     # also builds and tests hush-gui
cargo clippy --all-targets -- -D warnings
cargo clippy --all-targets --features gui -- -D warnings
cargo fmt --check
python setup/lint/ratchet --base origin/main  # no added code comments, and the module layering in setup/lint/rules/hush-layers.yml
python -m unittest discover -s setup/lint/tests
```

The lint needs [ast-grep](https://ast-grep.github.io) 0.51.1 on `PATH` (`pip install ast-grep-cli==0.51.1`); see [setup/lint/README.md](setup/lint/README.md). `features.json` lists every command, and `cargo test` fails when a command or flag is missing from it.

The tests give every case its own vault in a temp folder and a fixed `HUSH_KEY`, so they never touch the real keychain or the real vault. `harness/` holds a slower acceptance suite, written for Windows, whose platform-neutral scenarios also run on Linux, and the Linux Secret Service check; see [harness/README.md](harness/README.md).

## Security

See [SECURITY.md](SECURITY.md) for how to report a vulnerability.

## Licence

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.
