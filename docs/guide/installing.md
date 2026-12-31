# Installing Cheby

The [README](../../README.md#install) has the two commands that install the newest release. This page has the rest: what the installers need, their options, updates, checking a download, building from source and shell completion.

## Supported systems

| System  | Processors         | Needs                                           |
| ------- | ------------------ | ----------------------------------------------- |
| macOS   | Apple silicon      | –                                               |
| Linux   | x86-64 and aarch64 | glibc 2.36 or newer                             |
| Windows | x64 and arm64      | Windows 10 version 1803 or newer, or Windows 11 |

## What the installer does

The script puts `cheby` into `~/.cheby/bin` and adds that directory to `PATH`, in your shell's startup file or, on Windows, in your user environment.

| Option of `install.sh` | Option of `install.ps1` | What it does                |
| ---------------------- | ----------------------- | --------------------------- |
| `--nightly`            | `-Nightly`              | Installs the newest nightly |
| `--version 0.1.0`      | `-Version 0.1.0`        | Installs that release       |
| `--no-modify-path`     | `-NoModifyPath`         | Leaves `PATH` alone         |

On macOS and Linux, pass options after `sh -s --`:

```sh
curl -fsSL https://github.com/cheby-lang/cheby/releases/latest/download/install.sh | sh -s -- --nightly
```

In PowerShell:

```powershell
& ([scriptblock]::Create((irm https://github.com/cheby-lang/cheby/releases/latest/download/install.ps1))) -Nightly
```

## Updating

`cheby self update` replaces the binary with the newest release of its channel. `--stable` and `--nightly` change the channel, and `--version 0.1.0` installs that release.

## What `cheby build` needs

`cheby build` needs nothing else installed, with two exceptions.

**Packages with C code**, their own or a dependency's, need a C compiler:

- On macOS, install Xcode's command line tools with `xcode-select --install`.
- On Linux, install `gcc` or `clang`.
- On Windows, install Visual Studio's Build Tools with the C++ workload and build in its developer prompt.

**An executable for Windows** needs libraries of Microsoft. The first such build, on any system, asks you to accept Microsoft's licence terms and downloads them from Microsoft.

## Checking a download

Every archive on the [releases page](https://github.com/cheby-lang/cheby/releases) is listed in the release's `SHA256SUMS` and has a build-provenance attestation, which GitHub's `gh` checks:

```sh
gh attestation verify cheby-aarch64-apple-darwin.tar.gz --repo cheby-lang/cheby
```

macOS quarantines a `cheby` downloaded with a browser; `xattr -d com.apple.quarantine cheby` clears that. On Windows, `Unblock-File cheby.exe` does the same.

## Building from source

With Rust installed:

```sh
cargo install --git https://github.com/cheby-lang/cheby --locked --features bundled-runtime cheby_cli
```

Or from a checkout:

```sh
cargo install --path crates/cheby_cli --locked --features bundled-runtime
```

## Shell completion

`cheby completions <shell>` prints a script that turns completion of `cheby` on in bash, zsh, fish, elvish or PowerShell. Run it when the shell starts, so that the script always fits the `cheby` on your `PATH`:

| Shell      | Line for the shell's startup file                                 |
| ---------- | ----------------------------------------------------------------- |
| bash       | `eval "$(cheby completions bash)"`                                |
| zsh        | `source <(cheby completions zsh)`, after `compinit`               |
| fish       | `cheby completions fish \| source`                                |
| elvish     | `eval (cheby completions elvish \| slurp)`                        |
| PowerShell | `cheby completions powershell \| Out-String \| Invoke-Expression` |

Tab then completes the commands and their flags, and what `cheby` finds in the working directory: diagnostic codes for `cheby explain`, the package's module paths for `cheby run`, `cheby build` and `cheby test --module`, test names for `cheby test`, `.cheby` files, and modules and items for `cheby doc`, such as `cheby doc list::ma`.

Completion was tried in zsh, fish and bash 3.2 and 5.2. In elvish only the script's answers were checked, and PowerShell was not tried.

## Uninstalling

Delete `~/.cheby` and the line that `install.sh` added to your shell's startup file, or on Windows the entry in your user `PATH`.
