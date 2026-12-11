# Hush acceptance suite

Run from a hush checkout with Python 3 on native Windows or Linux. The suite
uses only the Python standard library; Git and the Rust toolchain must be
installed, and on Windows Node.js and npm too. Off Windows, the scenarios marked
`windows_only` (native console input, `npm.cmd` shims) print
`SKIP id: needs native Windows`, and the process checks read `/proc`. CI runs
both sets on Linux. No npm install, network access, VM, container, server, or daemon is
needed for scenarios.

```powershell
python harness/acceptance.py
python harness/acceptance.py
python harness/acceptance.py --set test
```

Each invocation builds with `cargo build --release --locked --offline` and
`CARGO_TARGET_DIR=<checkout>/target/acceptance`, or the inherited
`CARGO_TARGET_DIR` when set (relative paths resolve from the invoking directory). Rust
dependencies must already be cached. A build failure fails every scenario;
the runner never silently uses a stale binary. To use an existing executable:

```powershell
python harness/acceptance.py --hush C:/path/to/hush.exe
```

The supplied binary must be named `hush.exe` (`hush` off Windows), so npm and
executable discovery on PATH select the same binary as direct calls.

Some scenarios test an external project creation script, `new-project.py`,
which is not part of this repo. Pass its path with `--new-project`, or set
`HUSH_ACCEPTANCE_NEW_PROJECT`, to run them:

```powershell
python harness/acceptance.py --new-project C:/path/to/new-project.py
python harness/acceptance.py --set test --new-project C:/path/to/new-project.py
```

Without either, those scenarios print `SKIP id: no --new-project script` and
are left out of the total, which then shows the skip count, for example
`SCORE: 26/26 (5 skipped)`. Every other scenario runs as usual.

When a script is given, the helper is imported with `importlib` and called on
a fresh temporary Git repository. Its subprocess and executable discovery are
real, including the case where hush is absent from PATH. A given path that
does not exist, or a script without `link_hush`, is an acceptance failure,
never a skip or a fallback to a different script.
Additional cases run `main` with `--no-github`, temporary CODE/VAULT/GOALS paths,
and a temporary goal note. The `run` stub allows real Git init/add in that repo,
leaves the index staged instead of committing, and stubs the project
registration command the script keeps in `T3`. It refuses
other commands. Both sets assert that the hush vault project exists and both
link files are staged; the held-out case uses custom note metadata and a note
path containing spaces. No real GitHub, project registration or note write runs.
A `SystemExit` from `main` is caught and reported as a failure: it is not an
`Exception`, so letting it through would end the run with no SCORE line.

There are 31 development scenarios and 14 held-out scenarios. Each scenario
reports `PASS id: point N` or `FAIL id: point N: reason`; the last line is
`SCORE: n/m`. Exit status is zero only for a full score. The sets use different
data and app shapes; they share only the execution and isolation helpers.
Freeze both eval directories before changing hush to pass them. Anyone fixing a
failure should read the development set only.

Every scenario has a fresh temporary vault and repo. Every command that can
invoke hush receives that vault as `HUSH_HOME` and a fixed 64-hex test key as
`HUSH_KEY`. `CLAUDECODE`, `HUSH_PROJECT`, and `HUSH_ENV` are removed from the
inherited environment and added only by scenarios that exercise them. Names are
compared in upper case, because Windows variable names come in any casing
(`Hush_Key`). Git's
inherited routing and global configuration are isolated too. The real
Credential Manager and user vault are never needed. Temporary files and repos
are removed even after a scenario fails.
If cleanup itself fails, its note is appended to the original scenario failure.

Fake values are generated in memory and sent through stdin or private files
outside the repo. App files contain hashes only. Apps compare hashes and print
pass/fail markers; command output is captured, checked for plaintext, and never
echoed. Exception details and build output are withheld because they might
contain values. Migration cases deliberately create `.env.local` only in a
temporary repo, import and delete it, then scan the working tree, `git log -p`,
the link file, and vault files for plaintext in UTF-8 and UTF-16.

`console_delete.py` is launched in a hidden, native Windows console. It writes
project-name keystrokes through `WriteConsoleInputW` and passes a real `CONIN$`
handle as hush's stdin. The parent independently checks project listings and
vault bytes. Console failures count as failures. Process snapshots use the
native Toolhelp API to detect newly surviving hush processes without touching
other users' or existing hush processes.

Recovery-key mode gives hush real console input and output with `CLAUDECODE=1`.
It reads the hidden console screen and checks stderr for the fixed test key,
ignoring dashes and whitespace because the key prints in dashed groups and the
screen can wrap it, requires the AI-agent refusal, and emits only a value-free
marker. This makes
the test sensitive to removal of the agent guard even though a TTY guard remains.
The dev set also covers installed hush before setup, positional-value refusal,
and secret lookup from a descendant of a linked worktree. The positional-value
case passes a public marker rather than a generated value, because clap may echo
a rejected argument.

`acceptance.py` registers itself as the module `acceptance` before loading the
eval files, so evals that import it share one copy of its globals.

Limits: disk and history scans prove the fake values are absent after the
workflow; they do not inspect RAM, paging, crash dumps, OS telemetry, or recover
secrets already committed before migration. Removing committed secrets would
require a separate history rewrite. Absence of VM/container tools on the minimal
PATH is a fixture precondition, not a behavioral assertion about hush. The
behavioral checks run hush in a Git repo and a descendant with that PATH,
verify application hashes and exit status, and check for surviving hush
processes. They do not uninstall tools from the machine.

## Secret Service check

`secret_service.py` tests the Linux keychain path, which every other test
avoids by setting `HUSH_KEY`. With `HUSH_KEY` unset it runs `hush setup`,
checks with `secret-tool` that the key landed in the Secret Service, reads a
secret back from later hush processes, refuses `setup --recover` with a
different key, removes the stored key, and restores it with `setup --recover`
typed at a pseudo-terminal. It then prints the key with `hush recovery-key` in a
pseudo-terminal, removes it again and types the printed key back in. Last, with
`vault.toml` and the stored key removed, it checks that `setup --recover`
refuses a key that opens none of the secrets files, storing no key and writing
no `vault.toml`, and accepts the right one.

It never uses the D-Bus session or keyring it starts in. It re-runs itself
under its own `dbus-run-session` with a throwaway GNOME Keyring, unlocked with a
fixed password, whose data, config, cache and runtime folders are fresh
temporary folders, so it cannot reach a login keyring even when run by hand on
a desktop. It refuses to start outside that session, refuses to continue if a
hush key is already in the throwaway keyring, and removes the key and folders
when it ends:

```sh
python3 harness/secret_service.py target/debug/hush
```

It needs `dbus-run-session`, `gnome-keyring-daemon` and `secret-tool`
(Debian and Ubuntu packages `dbus`, `gnome-keyring` and `libsecret-tools`).
CI runs it inside a session of its own as well; the nested session is separate.
