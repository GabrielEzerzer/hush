# The desktop window

`hush-gui`: install, shortcuts, settings, and how its speed and memory were measured.

## Using it

`hush-gui` is an optional small window for finding, showing, copying, adding and deleting secrets without a terminal. It uses the same vault and key as `hush`, including `HUSH_HOME` and `HUSH_KEY`. Build it with the `gui` feature, and keep `hush` in the same folder, because copying goes through it:

```sh
cargo install --path . --features gui    # installs hush and hush-gui
```

It keeps running in the background. Ctrl+Alt+H shows or hides it from anywhere, and Esc or clicking elsewhere hides it. While a deletion is waiting for confirmation, Esc cancels that first. Starting `hush-gui` again shows the running window instead of opening a second one; `hush-gui --hidden` starts it without showing it.

The three most recently used projects appear as tiles. Other projects appear below them. Type to search project and secret names. Tab accepts the grey completion, Up and Down move the selection, and Enter opens it. A matching secret shows its project and the environment that will open. When a key exists in several environments, the window prefers `dev`.

In a project, choose an environment above the list of names. The eye shows or hides a value. The copy button runs `hush copy` and briefly shows a check mark on success. The same 30-second clipboard clearing applies.

Choose **+** to add a secret. Search for a project or type a new name, then select it with the arrow keys and Enter or click the row. The dice generates a random 16-character value using letters, digits and symbols safe in shells and `.env` files. The large **+** saves to `dev` and creates the project if needed.

To delete a secret, point at its row and click the bin, then **Delete**. Only the environment on screen is affected. To delete a project, click the bin beside its name. The window lists how many secrets each environment holds, and **Delete project** works once you type the project's name. Neither can be undone.

Open **…** in the search bar to choose Desktop (480 × 540) or Compact (400 × 460) and a dark or light theme. Smaller screens start in Compact. The window remembers these display choices on this machine in `hush-gui/display.json` in the local settings folder, separate from the vault. Pages slide in briefly as you move between them; on Windows, turning off **Animation effects** in the accessibility settings turns this off too.

Each time the window hides, it drops the vault key and every value it decrypted, and reads the vault again when it is shown. It is meant for a person at the screen: it shows `prod` environments without `--allow-prod`, and the `CLAUDECODE` refusals don't apply to it.

To start it at login:

- **Windows.** Press Win+R, open `shell:startup`, and create a shortcut there to `hush-gui.exe` with `--hidden` after the path in the shortcut's target.
- **macOS.** Add `hush-gui` under System Settings > General > Login Items, or start `hush-gui --hidden` from a LaunchAgent.
- **Linux.** Create `~/.config/autostart/hush-gui.desktop` with `[Desktop Entry]`, `Type=Application`, `Name=hush` and `Exec=hush-gui --hidden`. The window and clipboard require X11 or XWayland. Native Wayland cannot hide and refocus this window. Under XWayland the hotkey may only work while an X11 window has focus.

The window has only been run on Windows; on macOS and Linux it is untested.

## Speed and memory

On Windows, `hush-gui` runs as two processes. A small resident process owns the hotkey and the second-launch listener and never loads the key or the UI. Each time the window is shown, the resident starts a short-lived window process that draws with a CPU rasteriser into a layered Win32 window and exits when the window hides. macOS and Linux use a single process.

| Windows, release build | Result |
|---|---:|
| Time from hotkey to window | 41 ms |
| Private memory while hidden | 1.0 MB |
| Private memory while shown | 3.6 to 4.0 MB |
| CPU while hidden | 0% |
| CPU while shown and idle | under 1% |
| `hush-gui.exe` | 1.5 MB |
| `hush.exe` | 0.93 MB |

While the window is shown, both processes run, so the total is about 5 MB. The time from hotkey to window was measured on a vault of 20 projects, before the window process began loading UI Automation on every show for screen readers. The memory, CPU and file sizes were measured on commit `5c4ce8d` with a vault of 7 projects: private memory as Windows reports it for each process, and CPU over 2 s while shown and 5 s while hidden.

The recordings in the README use throwaway vaults with fake values; [`docs-assets/demo.tape`](../docs-assets/demo.tape) records the terminal one with [vhs](https://github.com/charmbracelet/vhs).
