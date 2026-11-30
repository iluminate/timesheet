# timesheet

Small CLI to log hours in the company timesheet app from the terminal. One binary, no Node. Login opens a browser and saves the session; Chrome is downloaded once if none is installed.

## Install

Linux x86_64:

```sh
curl -fsSL https://raw.githubusercontent.com/iluminate/timesheet/v1.0.2/install.sh | sh
```

It installs `~/.local/bin/timesheet`. To uninstall, run the same script with a flag:

```sh
sh install.sh --uninstall          # keeps the configuration
sh install.sh --uninstall --purge  # also deletes the configuration
```

Optional overrides: `TIMESHEET_BIN_DIR`, `TIMESHEET_HOME`, `TIMESHEET_VERSION`, `TIMESHEET_REPO`, `TIMESHEET_BASE_URL` (local files, for testing).

## Usage

```sh
timesheet init --emp CODE --project CODE --hours 8
timesheet login                        # sign in with 2FA; session is saved
timesheet                              # current period status
timesheet status --all --limit 6
timesheet fill 2026-11-18 --dry-run
timesheet fill 2026-11-18 --confirm=2026-11-18
timesheet submit 2026-11-18 --confirm=2026-11-18
```

Commands: `status` (default), `fill`, `submit`, `login`, `init`. Periods: `current`, `YYYY-MM-DD`, `DD-Mon-YYYY`. Global flags: `--json`, `--no-input`, `--no-color`, `-q`, `-v`, `--progress=compact|detailed|off`, `--version`, `--help`.

`login` never takes the cookie as an argument; without a TTY, use `--cookie-file FILE`.

## Configuration

`~/.config/timesheet/`: `config.json`, `cookie.txt` (`0600`) and `state.json`. `TIMESHEET_HOME` changes this folder.

## Build

```sh
cargo build --release
cp target/release/timesheet timesheet-linux-x86_64
sha256sum timesheet-linux-x86_64 > timesheet-linux-x86_64.sha256
```

Pushing a `v*` tag builds and uploads both files through GitHub Actions.
