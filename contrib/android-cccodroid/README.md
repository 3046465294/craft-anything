# Craft Anything on Android (cccodroid / arm64)

This directory contains an installer for running the prebuilt Linux **aarch64**
`craft-anything-cli` in [cccodroid](https://cc.codroid) — a native Android
terminal app that runs a Termux-style userland without root.

Tested with **craft-anything 0.7.0** on a vivo V2453A (Android 16, arm64).

## Why a special installer?

The Linux release binary is a normal glibc ELF (`libc`, `libm`, `libgcc_s`).
Two Android-specific facts make a naive install fail:

1. **W^X / SELinux**: on current Android (targetSdk 30+), raw `execve()` of ELF
   files or `#!` scripts living in the app's private data directory
   (`app_data_file`) is denied with `EACCES`. Scripts only work when executed
   by a shell that carries the cccodroid exec shim, and even then they fail
   when spawned from inside a glibc process (which is what `doctor`'s MCP
   self-test does).
2. **glibc vs bionic**: the binary needs `ld-linux-aarch64.so.1`; bionic has no
   such interpreter.

cccodroid solves this for its own tools by putting a symlink to the app's
`libccrun.so` (which lives in `/data/app/.../lib/arm64/`, an executable
location) into `files/loader-bin/`. When `libccrun.so` is executed as
`loader-bin/<name>`, it looks up `$PREFIX/bin/<name>`, recognises a glibc ELF
and launches it through `$PREFIX/glibc/lib/ld-linux-aarch64.so.1`. This
installer does exactly the same for Craft Anything.

## Install

From a cccodroid terminal, inside a checkout of this repository:

```sh
sh contrib/android-cccodroid/install-android.sh
# optional: sh contrib/android-cccodroid/install-android.sh 0.6.1
```

The script:

1. downloads `craft-anything-<ver>-linux-aarch64.tar.gz` and `SHA256SUMS.txt`
   from the official GitHub release and verifies the SHA256;
2. copies `craft-anything-cli` (and the GUI binary) to `$PREFIX/bin/`;
3. creates `$RUNTIME/loader-bin/craft-anything-cli` (and `craft-anything`) as
   symlinks to `libccrun.so`;
4. runs `craft-anything-cli setup --client claude_code --yes` if `claude` is on
   `PATH`, which registers the MCP server in `~/.claude.json` and installs the
   companion skill to `~/.claude/skills/craft-anything/`;
5. runs `craft-anything-cli doctor`.

Manual equivalent:

```sh
# after extracting the release tarball
cp craft-anything-0.7.0-linux-aarch64/bin/craft-anything-cli "$PREFIX/bin/"
chmod 700 "$PREFIX/bin/craft-anything-cli"
ln -sf "$CCAPP_LOADER_RUN" "$CCAPP_RUNTIME/loader-bin/craft-anything-cli"
craft-anything-cli setup --client claude_code --yes
craft-anything-cli doctor
```

## Using it from Claude Code

- Start a **new** Claude Code session after installation; the MCP tools appear
  as `mcp__craft-anything__*` (cccrodroid's gateway injects the global
  `mcpServers` entry via `--mcp-config`).
- The MCP server starts in **Clean room** mode and lists 31 core tools. Use
  `list_toolsets` / `enable_toolset` (e.g. `native`, `android`, `formats`) to
  expose more tools, and pass `--deep` on the CLI (or enable Deep mode) when
  you need to read a target's code/files.
- You can also drive everything from the CLI directly:

```sh
craft-anything-cli commands
craft-anything-cli --deep triage /path/to/binary --project ./demo.cany
craft-anything-cli mcp          # stdio MCP server
```

## Troubleshooting

- **`doctor` warns `binary:duplicates`** — harmless: it sees both
  `loader-bin/craft-anything-cli` and the real file in `$PREFIX/bin/`.
- **After updating cccodroid, `craft-anything-cli` says not found** — the app
  regenerates `loader-bin/`. Re-run this installer (or just recreate the two
  symlinks listed above).
- **MCP server "permission denied"** — make sure you are not pointing Claude
  Code at the glibc ELF directly; the command must be
  `.../loader-bin/craft-anything-cli mcp`.

## Credits & license

Craft Anything is © the storytold/craft-anything authors and is dual-licensed
under Apache-2.0 / MIT (see the repository root). This installer is an
unofficial Android/cccodroid packaging contribution and carries the same
license.
