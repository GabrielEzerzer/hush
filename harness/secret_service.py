# Stores, reuses, shows and recovers the vault key through a real Secret Service and terminal, with HUSH_KEY unset.
# It re-runs itself in a private D-Bus session with a throwaway GNOME Keyring in fresh data folders, never the login one.

import os
from pathlib import Path
import pty
import re
import secrets
import select
import shutil
import subprocess
import sys
import tempfile
import time

ITEM = ["service", "hush", "username", "vault-key"]
PARENT_BUS = "HUSH_SECRET_SERVICE_PARENT_BUS"
PREFIX = "hush-secret-service-"
START_KEYRING = ("printf throwaway | gnome-keyring-daemon --daemonize --unlock --components=secrets > /dev/null"
                 " && exec \"$0\" \"$@\"")


def fail(message, output=""):
    print("FAIL: " + message)
    if output:
        print(output)
    sys.exit(1)


def stored_key():
    result = subprocess.run(["secret-tool", "lookup", *ITEM], capture_output=True, text=True)
    return result.stdout.strip() if result.returncode == 0 else None


def hush(binary, env, *args, data=""):
    return subprocess.run([str(binary), *args], input=data, capture_output=True, text=True, env=env, timeout=60)


def in_terminal(binary, env, args, typed=None):
    pid, fd = pty.fork()
    if pid == 0:
        os.execve(str(binary), [str(binary), *args], env)
    output, sent = b"", False
    deadline = time.monotonic() + 60
    while time.monotonic() < deadline:
        ready, _, _ = select.select([fd], [], [], 1)
        if not ready:
            continue
        try:
            chunk = os.read(fd, 1024)
        except OSError:
            break
        if not chunk:
            break
        output += chunk
        if typed is not None and not sent and b"Recovery key:" in output:
            os.write(fd, typed.encode() + b"\n")
            sent = True
    else:
        os.kill(pid, 9)
    _, status = os.waitpid(pid, 0)
    os.close(fd)
    return os.waitstatus_to_exitcode(status), output.decode(errors="replace")


def isolate():
    if PARENT_BUS in os.environ:
        bus = os.environ.get("DBUS_SESSION_BUS_ADDRESS", "")
        data = Path(os.environ.get("XDG_DATA_HOME", "/"))
        if not bus or bus == os.environ[PARENT_BUS] or data.name != "data" or not data.parent.name.startswith(PREFIX):
            fail("not in the private D-Bus session and keyring this script starts; refusing to touch a keyring")
        return
    if shutil.which("dbus-run-session") is None or shutil.which("gnome-keyring-daemon") is None:
        fail("needs dbus-run-session and gnome-keyring-daemon to start a private keyring")
    temp = Path(tempfile.mkdtemp(prefix=PREFIX))
    try:
        env = {k: v for k, v in os.environ.items() if k != "GNOME_KEYRING_CONTROL"}
        env[PARENT_BUS] = os.environ.get("DBUS_SESSION_BUS_ADDRESS", "")
        for name in ("data", "config", "cache", "runtime"):
            (temp / name).mkdir(mode=0o700)
            env["XDG_" + name.upper() + ("_DIR" if name == "runtime" else "_HOME")] = str(temp / name)
        code = subprocess.run(["dbus-run-session", "--", "sh", "-c", START_KEYRING,
                               sys.executable, str(Path(__file__).resolve()), *sys.argv[1:]], env=env).returncode
    finally:
        shutil.rmtree(temp, ignore_errors=True)
    sys.exit(code)


def main():
    isolate()
    binary = Path(sys.argv[1]).resolve()
    if stored_key() is not None:
        fail("a hush key is already in the private keyring this script started")
    with tempfile.TemporaryDirectory(prefix="hush-secret-service-") as temp:
        env = {k: v for k, v in os.environ.items()
               if k not in {"HUSH_KEY", "HUSH_PROJECT", "HUSH_ENV", "CLAUDECODE"}}
        env["HUSH_HOME"] = str(Path(temp) / "vault")
        value = "secret-service-" + secrets.token_hex(16)
        try:
            run(binary, env, value)
        finally:
            subprocess.run(["secret-tool", "clear", *ITEM])
    print("PASS: setup stored the key, later commands reused it, recovery-key showed it, and setup --recover "
          "restored it and refused a key that opens no file")


def run(binary, env, value):
    created = hush(binary, env, "setup")
    if created.returncode != 0 or "the OS keychain" not in created.stderr:
        fail("hush setup did not store the key in the Secret Service", created.stderr)
    key = stored_key()
    if not key:
        fail("hush setup succeeded but secret-tool finds no hush item")

    for args, data in ((("setup",), ""), (("project", "create", "demo"), ""),
                       (("-p", "demo", "set", "TOKEN"), value)):
        result = hush(binary, env, *args, data=data)
        if result.returncode != 0:
            fail("hush " + " ".join(args) + " failed with the stored key", result.stderr)
    got = hush(binary, env, "-p", "demo", "get", "TOKEN")
    if got.returncode != 0 or got.stdout != value:
        fail("a later hush process did not read the secret with the stored key", got.stderr)

    other = "-".join(secrets.token_hex(4) for _ in range(8))
    code, output = in_terminal(binary, env, ["setup", "--recover"], other)
    if code == 0 or "different hush key" not in output:
        fail("setup --recover accepted a different key over the stored one", output.replace(key, "<key>"))

    recover_restores_a_typed_key(binary, env, key, value)
    recovery_key_prints_a_key_that_types_back_in(binary, env, key, value)
    recover_refuses_a_key_that_opens_no_file(binary, env, key, value)


def restore(binary, env, key, value, typed):
    code, output = in_terminal(binary, env, ["setup", "--recover"], typed)
    if code != 0:
        fail("setup --recover did not restore the key", output.replace(key, "<key>"))
    if stored_key() != key:
        fail("setup --recover did not put the same key back in the Secret Service")
    got = hush(binary, env, "-p", "demo", "get", "TOKEN")
    if got.returncode != 0 or got.stdout != value:
        fail("the secret did not read back after setup --recover", got.stderr)


def recover_restores_a_typed_key(binary, env, key, value):
    subprocess.run(["secret-tool", "clear", *ITEM], check=True)
    lost = hush(binary, env, "-p", "demo", "get", "TOKEN")
    if lost.returncode == 0 or "--recover" not in lost.stderr:
        fail("with the key removed from the Secret Service, get did not point to setup --recover", lost.stderr)
    restore(binary, env, key, value, key)


def recovery_key_prints_a_key_that_types_back_in(binary, env, key, value):
    code, output = in_terminal(binary, env, ["recovery-key"])
    shown = re.findall(r"\b[0-9a-f]{8}(?:-[0-9a-f]{8}){7}\b", output)
    if code != 0 or shown != [key]:
        fail("recovery-key in a terminal did not print the stored key once", output.replace(key, "<key>"))
    subprocess.run(["secret-tool", "clear", *ITEM], check=True)
    restore(binary, env, key, value, shown[0].replace("-", " ").upper())


def recover_refuses_a_key_that_opens_no_file(binary, env, key, value):
    meta = Path(env["HUSH_HOME"]) / "vault.toml"
    saved = meta.read_text()
    meta.unlink()
    subprocess.run(["secret-tool", "clear", *ITEM], check=True)
    other = "-".join(secrets.token_hex(4) for _ in range(8))
    code, output = in_terminal(binary, env, ["setup", "--recover"], other)
    shown = output.replace(key, "<key>").replace(other, "<other key>")
    if code == 0 or "opens none of the" not in output:
        fail("with vault.toml missing, setup --recover accepted a key that opens no secrets file", shown)
    if stored_key() is not None:
        fail("setup --recover stored a key that opens no secrets file")
    if meta.exists():
        fail("setup --recover wrote vault.toml for a key that opens no secrets file")
    restore(binary, env, key, value, key)
    if meta.read_text() != saved:
        fail("setup --recover wrote a vault.toml that differs from the original")


if __name__ == "__main__":
    main()
