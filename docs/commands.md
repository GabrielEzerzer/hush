# Using hush

How a project uses hush, every command, and environments.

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
| `hush set NAME --generate` | Store a random 16-character value of letters, digits and symbols without showing it. It never replaces an existing secret |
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

`hush set`, `hush import` and the desktop window refuse names that decide which code a program loads when it starts: `NODE_OPTIONS`, `JAVA_TOOL_OPTIONS`, `JDK_JAVA_OPTIONS`, `_JAVA_OPTIONS`, `BASH_ENV`, `LD_PRELOAD`, `LD_LIBRARY_PATH`, `LD_AUDIT`, `DYLD_INSERT_LIBRARIES`, `DYLD_LIBRARY_PATH`, `PATH`, `PATHEXT`, `COMSPEC`, and every name starting with `npm_config_`, which npm reads as its settings. Case does not matter. A dotenv library reads its file after the program has started, too late to change how that program loads, though programs it starts later still see the values. `hush run` sets them before the program starts, where a value from an untrusted `.env` file could run code in it at once. Set them in your shell or start script instead.

That list covers common loaders, not every runtime's variables, such as `RUBYOPT`, `PERL5OPT`, `DOTNET_STARTUP_HOOKS` or `PYTHONPATH`, so review a `.env` file from someone else before importing it. A name stored before hush began refusing it still reaches `hush run`; remove it with `hush rm` ([#31](https://github.com/GabrielEzerzer/hush/issues/31)).

`hush import` refuses a file that holds a `$` outside single quotes, unless it is escaped as `\$` or sits in a comment. Dotenv parsers replace `$NAME` and `${NAME}` with variables from the environment, so such a file could copy `HUSH_KEY` or a shell token into a stored value. As a second safeguard, `hush import` empties its own environment before it parses the file, so a `$` the check misses has nothing to copy. The error names the line; single-quote the value or escape the `$`, then import again. Nothing is written until the whole file passes. Parse errors name the file and line but never show the line's content, since it may hold a value. A UTF-8 byte order mark at the start of the file, which some Windows editors add, is ignored.

## Environments

Each project has as many environments as you need. `dev` is the default. Give production environments a name that starts with `prod`, such as `prod`, `production` or `prod-eu`: hush refuses to read any environment whose name starts with `prod` (`get`, `export`, `run`) unless you pass `--allow-prod`, so a test or seed script can't pick up production credentials by accident. Listing names and storing values in them needs no flag.
