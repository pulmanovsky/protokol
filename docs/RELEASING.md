# Releasing

0. Put the pinned whisper.cpp sources in place (once after cloning, and again when the pin in the script changes): `scripts/fetch-whisper-cpp.sh` from the repository root.

   Files kept out of git must be in place too, or the build quietly leaves them out (the bundle's resource list is a pattern): the word-alignment model `frontend/src-tauri/aligner-model/w2v-uk-int8.onnx` and `vocab.json` (see the README there), and the sidecars in `frontend/src-tauri/binaries`. A fresh clone or worktree has none of them.

   The `llama-helper` sidecar (the built-in document model) is built separately and only when it changes, from the repository root, in a fresh target folder (a folder left by a failed configure fails with «No rule to make target 'Makefile'»):

   ```bash
   DEVELOPER_DIR=/Library/Developer/CommandLineTools CI=true \
   CMAKE_TOOLCHAIN_FILE="$PWD/llama-helper/no-openssl.cmake" \
   CARGO_TARGET_DIR=<a new empty folder> \
   RUSTFLAGS="--remap-path-prefix=$HOME=~ -C link-arg=-Wl,-S" \
   CFLAGS="-ffile-prefix-map=$HOME=~" CXXFLAGS="-ffile-prefix-map=$HOME=~" \
     cargo build --release -p llama-helper --features metal --target aarch64-apple-darwin
   ```

   Then copy `<target folder>/aarch64-apple-darwin/release/llama-helper` to `frontend/src-tauri/binaries/llama-helper-aarch64-apple-darwin` (mode 755) and check `strings <helper> | grep -c /Users/` = 0. Use the Command Line Tools here, not Xcode: with Xcode's toolchain the helper wrote the same documents but 4–12% slower (13.12.2026), and Xcode's linker cannot read the Command Line Tools' newer SDK, so the two cannot be mixed. The toolchain file turns OpenSSL off (the helper never uses it; Homebrew's OpenSSL 4 breaks llama.cpp's bundled HTTP library). `cargo` and `cmake` come from Homebrew on the build Mac.

1. Build with the update signing key in the environment (the private key is kept off the repository, in the build Mac's login Keychain; macOS asks once per build to allow each of the two reads):

   ```bash
   security unlock-keychain -p "$(security find-generic-password -a protokol -s 'Protokol signing keychain' -w)" \
     ~/Library/Keychains/protokol-signing.keychain-db
   cd frontend
   RUSTFLAGS="--remap-path-prefix=$HOME=~ -C link-arg=-Wl,-S" \
   CFLAGS="-ffile-prefix-map=$HOME=~" CXXFLAGS="-ffile-prefix-map=$HOME=~" \
   DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer \
   TAURI_SIGNING_PRIVATE_KEY="$(security find-generic-password -a protokol -s 'Protokol updater key' -w)" \
   TAURI_SIGNING_PRIVATE_KEY_PASSWORD="" \
   APPLE_SIGNING_IDENTITY="Protokol Code Signing" \
     pnpm exec tauri build --target aarch64-apple-darwin --bundles app,dmg -- --features metal
   ```

   Never add `citadel-http` to a release build: that feature lets a test copy talk plain http to a Citadel server in the local network (`--features metal,citadel-http`, test copies only). Check: `strings <app>/Contents/MacOS/protokol | grep -c "citadel-http-test-build"` must print 0.

   `APPLE_SIGNING_IDENTITY` signs the app and its sidecars with the project's own self-signed certificate instead of the ad-hoc signature in `tauri.conf.json` (`"-"`, kept for anyone building from the public sources). macOS remembers microphone and system-sound access by the app's designated requirement; with the certificate it stays `identifier "ua.protokol.app" and certificate root = H"…"` from build to build, so access survives updates (with ad-hoc signing it is the build's hash and access is asked again after every update). The certificate and its key live in a separate keychain on the build Mac, unlocked before the build, with a password-protected backup kept off the repository. If they are lost, a new certificate works the same way, but every Mac asks for access once more. Check after the build: `codesign -dv --verbose=4 <app>` shows `Authority=Protokol Code Signing` and the runtime flag; `codesign -d -r- <app>` shows the requirement above with the same certificate hash as the previous release. Gatekeeper still treats the app as from an unidentified developer (no notarization): the first opening of a downloaded copy needs Open from the context menu, as before.

   The prefix maps keep the build machine's home folder (and so the login name) out of the published binaries; without them every crate's source path is written in as `/Users/<name>/…`. `-Wl,-S` leaves the debug map out at link time, so the paths stay out even when the Rust toolchain's own strip fails (it did on 0.4.1: it could not find `libLLVM.dylib`). `DEVELOPER_DIR` uses Xcode's tools for this build when the Command Line Tools are the active developer folder.

2. Check that the bundle holds the same files as the previous release (`find <app> -type f | sort`, compare; the `.dmg` is about 280 MB, most of it the alignment model). Check that no test hooks are in the build: `strings <app>/Contents/MacOS/protokol | grep PROTOKOL_TEST` must print nothing. Check that no local paths of the build Mac are in it: `strings <app>/Contents/MacOS/* | grep -c "/Users/$(whoami)"` must print 0. Other `/Users/` paths come from the prebuilt ONNX Runtime library (its own build machine): `grep -c "/Users/"` must print the same count as the previous release (545 from 0.4.23 on, when the rebuilt `llama-helper` dropped its 161). Check the FFmpeg inside: `<app>/Contents/MacOS/ffmpeg -version` starts with `ffmpeg version <version>-protokol-lgpl` and its configuration has no `--enable-gpl`.

3. Make the update package:

   ```bash
   scripts/make-update.sh <out-dir> https://github.com/pulmanovsky/protokol/releases/download/v<version> "<notes>"
   ```

4. Create a GitHub release `v<version>` and upload the `.dmg`, the `.app.tar.gz`, `latest.json` and the FFmpeg source archive the app's `ffmpeg` was built from (`ffmpeg-<version>.tar.xz` from https://ffmpeg.org/releases/ , the version and SHA-256 in `frontend/scripts/build-ffmpeg-macos.sh`; the LGPL asks for the source next to the binary). Apps read `releases/latest/download/latest.json`.

The public key is in `tauri.conf.json`. The private key and the signing certificate also have a backup in an encrypted disk image kept off the repository. If the private key is lost, installed copies can no longer accept updates; if it leaks, publish a new version with a new key.
