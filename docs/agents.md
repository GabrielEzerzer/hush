# hush and AI coding agents

What an agent may run, and the rules to put in its instructions.

## Rules for AI agents

hush is built so a coding agent can work in a repo that uses secrets without ever seeing them. When an agent runs a command, its output goes into the model's context and is sent to the model provider. So agents may use `hush init`, `hush list`, `hush import`, `hush run`, `hush copy`, `hush set NAME --generate`, and `hush set` with the value piped in from a file the user provided, but they must never see a value. Put these rules in your agent's instructions file (for example `CLAUDE.md` or `AGENTS.md`):

- Use a secret through `hush run -- CMD`, which hands it to the program, never by printing it.
- To create a new password, such as one for a database, run `hush set NAME --generate`. It stores the value without showing it. The value is 16 characters, too short for some session and signing keys, so check what the program needs.
- Never remove a secret you did not create.
- To fill a password field in a browser, click the field first, then run `hush copy NAME`, then paste as the very next action, so the 30 s don't run out and the paste can't pick up something the user copied since. Paste only into a field the page shows as masked (dots or asterisks); in a plain-text field the value would appear in the next page snapshot or screenshot.
- Never read the clipboard, and never run a program through `hush run` that prints its environment.

hush enforces part of this itself. When `CLAUDECODE` is set to a non-empty value, as it is in every shell Claude Code starts, hush refuses `get`, `export`, `recovery-key` and `--allow-prod`. `run` and `copy` stay allowed, since neither shows a value. Other agents don't set `CLAUDECODE`; to get the same refusals with them, set `CLAUDECODE=1` in the environment the agent's shell starts with.

This guards against accidents, not against an agent working around it: it can't stop `hush run` from starting a program that prints its environment, or an agent from reading the clipboard after `hush copy`. These rules depend on the agent cooperating. An agent's shell runs as your user, and any process running as your user can read the vault key from the OS keychain and decrypt the vault itself. [SECURITY.md](../SECURITY.md#threat-model-for-ai-agents) sets out what an agent can and can't see.
