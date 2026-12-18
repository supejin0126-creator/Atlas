# Atlas Development Environment

This document records the verified local development environment, Android SDK/NDK configuration, Rust targets, and Quality Gate commands for Atlas (Windows, Linux, and Android).

## 1. Host Toolchain (Verified)

| Tool | Version | Notes |
|---|---|---|
| Rust (`rustc` / `cargo`) | `1.100.0` | Stable toolchain |
| Node.js | `v24.16.0` | For Tauri frontend (Phase 8+) |
| npm | `12.0.2` | Bundled with Node.js |
| Java (JDK/JRE) | `21.0.9 LTS` | Required for Android Gradle / Tauri Android builds |
| Android CLI (`android.exe`) | `1.1.16919734` | `C:\Users\ngy-s\AppData\AndroidCLI\android.exe` |

### Tauri CLI Readiness

Node.js (`v24.16.0`) and npm (`12.0.2`) are installed and ready. `@tauri-apps/cli` is not globally installed in Phase 0; in Phase 8 (UI Integration), install it as a project devDependency (`npm install -D @tauri-apps/cli`) or via `cargo install tauri-cli`.

## 2. Installed Rust Targets

Installed via:

```powershell
rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
```

Active targets:

- `x86_64-pc-windows-msvc` (host)
- `aarch64-linux-android` (64-bit ARM Android devices)
- `armv7-linux-androideabi` (32-bit ARM Android devices)
- `x86_64-linux-android` (Android emulators)

## 3. Android SDK & NDK Configuration

Managed via Android CLI (`C:\Users\ngy-s\AppData\AndroidCLI\android.exe`):

- **ANDROID_HOME**: `C:\Users\ngy-s\AppData\Local\Android\Sdk`
- **NDK_HOME**: `C:\Users\ngy-s\AppData\Local\Android\Sdk\ndk\27.3.13750724`

Installed SDK packages (`android sdk list`):

- `platforms/android-36` (`2.0.0`)
- `build-tools/36.0.0` (`36.0.0`)
- `ndk/27.3.13750724` (`27.3.13750724`)
- `cmake/3.31.6` (`3.31.6`)
- `platform-tools` (`37.0.1`)

### Cross-Compiling Rust for Android on Windows (PowerShell)

When compiling crates with native C dependencies (such as `rusqlite` with the `bundled` feature) for `aarch64-linux-android`, point `cc` and Cargo to the NDK LLVM toolchain in the current PowerShell session:

```powershell
$env:ANDROID_HOME = 'C:\Users\ngy-s\AppData\Local\Android\Sdk'
$env:NDK_HOME = 'C:\Users\ngy-s\AppData\Local\Android\Sdk\ndk\27.3.13750724'
$ndkBin = "$env:NDK_HOME\toolchains\llvm\prebuilt\windows-x86_64\bin"

$env:CC_aarch64_linux_android = "$ndkBin\aarch64-linux-android24-clang.cmd"
$env:CXX_aarch64_linux_android = "$ndkBin\aarch64-linux-android24-clang++.cmd"
$env:AR_aarch64_linux_android = "$ndkBin\llvm-ar.exe"
$env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = "$ndkBin\aarch64-linux-android24-clang.cmd"

cargo check --workspace --target aarch64-linux-android
```

`ANDROID_HOME` and `NDK_HOME` are also persisted in the Windows User environment variables.

## 4. Quality Gate Commands (`spec.md` Section 19.3)

Run from the repository root:

```powershell
# 1. Code formatting
cargo fmt --all -- --check

# 2. Clippy lints (zero warnings)
cargo clippy --workspace --all-targets -- -D warnings

# 3. Build and test workspace
cargo build --workspace
cargo test --workspace

# 4. Android target check (with NDK env vars above)
cargo check --workspace --target aarch64-linux-android
```

## 5. Windows PowerShell Path Quoting Warning

The workspace path `D:\a\파일관리;자` contains a semicolon (`;`), which PowerShell interprets as a statement separator. **Always wrap workspace paths in single or double quotes in PowerShell**:

```powershell
Set-Location 'D:\a\파일관리;자'
```

Unquoted paths such as `cd D:\a\파일관리;자` will fail because PowerShell splits the command at `;`.
