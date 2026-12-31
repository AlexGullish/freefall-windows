# Freefall for Windows (Windows-supported fork)

This repository is a **Windows-focused fork** of
[walidboulanouar/freefall](https://github.com/walidboulanouar/freefall), based
on Freefall v0.6.0 (`fa158a3`). It keeps the upstream codebase, protocol and
product approach intact and concentrates on making the Windows client work the
same way as the macOS client.

Upstream remains the official Freefall project for its website, releases,
macOS app and Linux preview. This fork is maintained separately under
[AlexGullish/freefall-windows](https://github.com/AlexGullish/freefall-windows).

## What this fork adds on Windows

- **Drive mode consent** matching macOS: `--mode drive` requires
  `--drive-consent`; the consent is sent in `session.create` and `client.state`.
- **Interactive confirmations**: `confirm.request` is answered in the terminal
  in real runs (Enter allows, `n` or timeout denies, safe default deny), with
  `--confirm yes|no` and `--confirmations on|off` matching the macOS CLI.
- **Real drawing layer** (`draw` / `draw.visible`): a click-through layered
  window per display using `UpdateLayeredWindow` and GDI+, with shapes, ink,
  labels, step badges, note cards, the markdown answer card, hover close
  button, drawing context menu, clipboard Copy, one-Esc clear, and a tray icon
  to pause/resume drawing or erase all drawings. Drawings never post input and
  never cover password fields.
- **Protocol and docs** updated for Windows drawing and confirmation support.

See [clients/windows/README.md](clients/windows/README.md) for the Windows
client's CLI, backends and test coverage.

## Windows status and remaining gaps

Working in this fork: capture, UI Automation, Background/Drive input, Esc
twice and takeover, Drive consent, terminal confirmations, and the drawing
overlay described above.

Still missing compared with the macOS app:

- Voice/audio push-to-talk and voice playback (the Swift `freefall-client`
  also sends no microphone audio; this is still macOS-app functionality).
- The macOS-app-only UI: menu-bar app, companion, onboarding, settings,
  history, speech model management and updates.
- Linux drawing remains upstream TODO.

## Branches and upstream sync

- `main` is the Windows-supported fork branch.
- `upstream` points at `https://github.com/walidboulanouar/freefall.git`.
- `origin` points at `https://github.com/AlexGullish/freefall-windows.git`.

To bring in upstream changes:

```bash
git fetch upstream
git switch main
git merge upstream/main
```

Resolve conflicts with the Windows changes in `clients/core`,
`clients/windows` and `protocol/`, then run the tests below before pushing.

## Build and test on Windows

```powershell
cargo test --locked --manifest-path clients/Cargo.toml -p freefall-client-core -p freefall-windows
cargo test --locked --manifest-path clients/Cargo.toml -p freefall-protocol
```

The real desktop end-to-end tests run with `FREEFALL_WINDOWS_E2E=1` on a
Windows desktop. Packaging stays as upstream documents in
`clients/windows/README.md` and `packaging/build-msi.ps1`.

## License

Same license as upstream Freefall (MIT). See [LICENSE](LICENSE).
