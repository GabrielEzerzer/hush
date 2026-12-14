# How hush protects secrets

What hush does to keep values safe at rest and on the command line. The README lists [what it does not protect against](../README.md#what-hush-does-not-protect-against). To report a vulnerability, see [SECURITY.md](../SECURITY.md).

## How secrets are protected

- **At rest.** Each project and environment is one file, `projects/<project>/<env>.hush`, encrypted with XChaCha20-Poly1305 under the vault key. Secret names and values are both inside the encrypted part. Project and environment names are folder and file names, so they are visible.
- **The key** is random and lives in the OS keychain, not next to the vault. Copying the vault folder without the key gives an attacker nothing they can read.
- **Tampering.** A modified file fails to decrypt. Each file is bound to its project and environment, so a file copied over another project's or another environment's file is rejected rather than read.
- **Writes** take a per-project lock and replace the file through a rename, so concurrent `hush set` calls don't lose each other's changes and a crash never leaves a half-written file. A wrong key or a damaged file stops the write before anything changes.
- **Command lines.** `hush set` never takes the value as an argument, so values don't end up in shell history or process listings.
