# <img src="pods/assets/icon.ico" width="40" height="40" alt=""> pods.exe

Connect headphones in one click.

<img src="pods/assets/pods-readme.png" width="480" alt="The connected pods.exe earbud icon in the Windows system tray beside the 7:32 PM clock.">

### Install

| Download | Source | Bytes |
| --- | --- | ---: |
| [**pods.exe**](dist/pods.exe?raw=true) | [Rust, x64](pods/) | 107,520 |
| [**pods-arm64.exe**](dist/pods-arm64.exe?raw=true) | [Rust, ARM64](pods/) | 110,592 |

Choose the build matching your Windows architecture so Windows Radio status reporting works natively.

### Features

- The [tray icon]([https://support.microsoft.com/en-us/windows/experience/personalization/customize-the-taskbar-in-windows](https://support.microsoft.com/en-us/windows/experience/personalization/customize-the-taskbar-in-windows#:~:text=To%20customize%20the%20system%20tray%20area%3A)) shows connection status, matches the taskbar theme, and spins as connections change. It shows the crossed-out icon only when Windows confirms Bluetooth is off or disabled, and uses a neutral unavailable state when headphones or radio status cannot be confirmed.
- Click to connect and route audio to your headphones. Click again to disconnect.
- Hover for the name and battery level (if available).
- Right-click to choose headphones or open Bluetooth settings.
- Set a keyboard shortcut to connect or disconnect from anywhere.
- Toggle **Start with Windows**.

### Build and validate

From `pods/` (uses the pinned nightly toolchain in `pods/rust-toolchain.toml` with MSVC build tools and the Windows SDK):

```powershell
cargo test --target x86_64-pc-windows-msvc
cargo test --target aarch64-pc-windows-msvc
cargo build --release --target x86_64-pc-windows-msvc
cargo build --release --target aarch64-pc-windows-msvc
```

To run a read-only hardware discovery and radio check on your current PC without changing Bluetooth state:

```powershell
cargo test live_read_only_snapshot -- --ignored --nocapture
```

### Uninstall

Uncheck **Start with Windows**, then delete `pods.exe`.

## <img src="pods/assets/icon-tiny.ico" width="40" height="40" alt=""> Tiny editions (experimental)

Inspired by [Tiny Tool Town](https://www.tinytooltown.com/)

| Download | Source | Bytes |
| --- | --- | ---: |
| [pods-smaller.exe](dist/pods-smaller.exe?raw=true) | [Assembly, x64](experimental/smaller/pods.asm) | 6,144 |
| [pods-tiny.exe](dist/pods-tiny.exe?raw=true) | [Machine code, x86](experimental/tiny/pods.hex) | 732 |

Note, antivirus tools may flag these unsigned builds due to their unusual construction.

### Features

- The tray icon lights up when any headphones are connected.
- Click to connect all paired headphones. Click again to disconnect.
- Right-click to quit.
- Smaller uses a 32×32 icon. Tiny uses an 8×8 icon.
- Tiny is 340 bytes smaller than the [MIT license](LICENSE) in Git. The [build script](experimental/tiny/build-tiny.cmd) enforces this limit.
- Runs on my machine
