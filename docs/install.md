# Installing and setting up hush

Platforms, install options, first-time setup, moving to a new machine and machines without a keychain.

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
