set shell := ["bash", "-uc"]
set positional-arguments

version := `awk -F'"' '/^version = / {print $2; exit}' Cargo.toml`

default: check

# Format all code.
fmt:
    cargo fmt --all

# Check formatting without changing files.
fmt-check:
    cargo fmt --all -- --check

# Lint every target.
lint:
    cargo clippy --workspace --all-targets -- -D warnings

# Run all tests.
test:
    cargo test --workspace

# Enforce the real-time preview budgets with release optimization.
perf:
    cargo test --release -p stitch-domain -p stitch-ui-core --lib -- --ignored --test-threads=1 --nocapture

# Runs in Docker containers that see only the source (read-only), cargo's
# crate cache and their own folders, without network: a mutant can turn any
# line into a delete. One container per crate runs at the same time and
# results go to `target/mutants/<crate>`. Crate names, such as `domain` or
# `stitch-vision`, limit the run to those crates; without them all crates
# run. Other arguments, such as `-f <file>`, go to one container, and its
# results go to `target/mutants`.
# Find code changes that no test notices.
test-mutants *args:
    #!/usr/bin/env bash
    set -euo pipefail
    if ! docker info >/dev/null 2>&1; then
        echo "test-mutants: Docker is not running; mutation tests run only in a container" >&2
        exit 1
    fi
    image=ducttape-mutants
    checkout="$(printf %s "$PWD" | shasum | cut -c1-8)"
    crates=(stitch-domain stitch-application stitch-vision stitch-imaging stitch-storage stitch-ui-core stitch-agent ducttape)
    if [ $# -gt 0 ] && [[ "$1" == -* ]]; then
        crates=(all)
    elif [ $# -gt 0 ]; then
        crates=()
        for crate in "$@"; do
            case "$crate" in
                app) crates+=(ducttape) ;;
                stitch-*|ducttape) crates+=("$crate") ;;
                *) crates+=("stitch-$crate") ;;
            esac
        done
    fi
    # A crate already mutating in this checkout finishes first; other crates
    # and other checkouts run alongside.
    for crate in "${crates[@]}"; do
        while [ -n "$(docker ps -q --filter "label=$image=$checkout-$crate")" ]; do
            echo "test-mutants: waiting for the $crate run in progress" >&2
            sleep 30
        done
    done
    docker build -q -t "$image" -f docker/mutants.Dockerfile docker >/dev/null
    volume() {
        if ! docker volume inspect "$1" >/dev/null 2>&1; then
            docker volume create "$1" >/dev/null
            docker run --rm --user 0 -v "$1:/volume" "$image" chmod 777 /volume
        fi
    }
    volume ducttape-cargo
    # Every exit stops this run's containers and deletes its work volumes,
    # which hold a copy of the source and its build; the crate cache stays.
    volumes=()
    cleanup() {
        local crate running
        for crate in "${crates[@]}"; do
            running="$(docker ps -q --filter "label=$image=$checkout-$crate")"
            if [ -n "$running" ]; then
                docker kill $running >/dev/null 2>&1 || true
            fi
        done
        for work in ${volumes[@]+"${volumes[@]}"}; do
            for _ in 1 2 3 4 5 6 7 8 9 10; do
                docker volume rm "$work" >/dev/null 2>&1 && break
                sleep 1
            done
        done
    }
    trap cleanup EXIT
    trap 'exit 130' INT TERM
    user="$(id -u):$(id -g)"
    docker run --rm --user "$user" -v "$PWD:/src:ro" -v ducttape-cargo:/cargo -w /src \
        "$image" cargo fetch --locked --quiet
    # mutate <name> <output folder> <cargo-mutants arguments...>
    mutate() {
        local name="$1" work="ducttape-work-$checkout-$1" out="$2"
        shift 2
        volume "$work"
        mkdir -p "$out"
        docker run --rm --label "$image=$checkout-$name" --read-only --network none --cap-drop ALL \
            --security-opt no-new-privileges --user "$user" \
            -e HOME=/work -e TMPDIR=/work -e CARGO_NET_OFFLINE=true -e CARGO_BUILD_JOBS=2 \
            -v "$PWD:/src:ro" -v "$PWD/$out:/out" \
            -v ducttape-cargo:/cargo -v "$work:/work" -w /src \
            "$image" cargo mutants --output /out "$@"
    }
    for crate in "${crates[@]}"; do
        volumes+=("ducttape-work-$checkout-$crate")
        volume "ducttape-work-$checkout-$crate"
    done
    if [ "${crates[0]}" = all ]; then
        mutate all target/mutants "$@"
        exit
    fi
    pids=()
    mkdir -p target/mutants
    for crate in "${crates[@]}"; do
        mutate "$crate" "target/mutants/$crate" --package "$crate" \
            > "target/mutants/$crate.log" 2>&1 &
        pids+=($!)
    done
    echo "test-mutants: ${#crates[@]} crates running; logs in target/mutants/<crate>.log"
    status=0
    for index in "${!crates[@]}"; do
        crate="${crates[$index]}"
        wait "${pids[$index]}" || status=$(( $? > status ? $? : status ))
        out="target/mutants/$crate/mutants.out"
        count() { cat "$out/$1.txt" 2>/dev/null | wc -l | tr -d ' '; }
        echo "$crate: $(count caught) caught, $(count missed) missed, $(count timeout) timed out"
    done
    exit "$status"

# Remove what interrupted mutation runs leave behind: stopped containers and
# work volumes. Volumes of a running run are in use and stay. The git hooks
# run it on pull and push.
clean-mutants:
    #!/usr/bin/env bash
    docker info >/dev/null 2>&1 || exit 0
    docker container prune -f --filter label=ducttape-mutants >/dev/null
    for work in $(docker volume ls -q --filter name=^ducttape-work-); do
        docker volume rm "$work" >/dev/null 2>&1 || true
    done

# Run every check, then the mutation tests. Not part of the push hook.
test-everything: check test-mutants

# Build the release binary for the host.
build:
    cargo build --release --locked -p ducttape

# Build the release binary for an explicit Rust target triple.
build-target target:
    cargo build --release --locked --target {{ target }} -p ducttape

# Run the application. Skips release LTO for fast rebuilds.
run:
    cargo run --profile fast -p ducttape

# Full release pipeline: deterministic checks and host installers.
release: fmt-check lint test package

# Create the installers and archives for the host in dist/.
package:
    #!/usr/bin/env bash
    set -euo pipefail
    just clean-dist
    case "$(uname -s)" in
        Darwin)
            just package-macos
            ;;
        Linux)
            made=0
            if command -v dpkg-deb >/dev/null 2>&1; then
                just package-deb
                made=1
            fi
            if command -v makepkg >/dev/null 2>&1; then
                just package-arch
                made=1
            fi
            if [ "$made" -eq 0 ]; then
                echo "error: install dpkg-deb (Ubuntu) or makepkg (Arch/Omarchy)" >&2
                exit 1
            fi
            ;;
        *)
            echo "error: unsupported host: $(uname -s)" >&2
            exit 1
            ;;
    esac
    just package-portable
    rm -rf dist/deb dist/arch dist/portable dist/macos
    just checksums

# The desktop shows `ducttape`; the other appearances sit next to it under
# their own names (`ducttape-dark`, ...) for a desktop entry or theme to use.
# Put the icons and the software center entry below a share folder.
_linux-share share:
    #!/usr/bin/env bash
    set -euo pipefail
    theme="$1/icons/hicolor"
    mkdir -p "$theme/scalable/apps" "$theme/48x48/apps" "$theme/256x256/apps"
    install -m644 packaging/ducttape.svg packaging/icons/ducttape-*.svg "$theme/scalable/apps/"
    for size in 48 256; do
        install -m644 "packaging/icons/ducttape-$size.png" "$theme/${size}x${size}/apps/ducttape.png"
    done
    mkdir -p "$1/metainfo"
    install -m644 packaging/com.bespoke_code.ducttape.metainfo.xml "$1/metainfo/"

# Desktops read icon folders without a cache, so only an existing one is updated.
# Tell the desktop that icons and launchers below a share folder changed.
_linux-refresh share:
    #!/usr/bin/env bash
    theme="$1/icons/hicolor"
    [ -d "$theme" ] && touch "$theme"
    [ -f "$theme/icon-theme.cache" ] && gtk-update-icon-cache -f -t "$theme" >/dev/null 2>&1
    [ -d "$1/applications" ] && update-desktop-database "$1/applications" >/dev/null 2>&1
    exit 0

# Build an Ubuntu/Debian package.
package-deb:
    #!/usr/bin/env bash
    set -euo pipefail
    umask 022
    command -v dpkg-deb >/dev/null 2>&1 || { echo "error: dpkg-deb is required" >&2; exit 1; }
    just build
    version="{{ version }}"
    arch="$(dpkg --print-architecture)"
    root="dist/deb/ducttape_${version}_${arch}"
    rm -rf "$root"
    install -Dm755 target/release/ducttape "$root/usr/bin/ducttape"
    mkdir -p "$root/usr/share/applications" "$root/usr/share/doc/ducttape" "$root/DEBIAN"
    sed 's|@EXEC@|ducttape|g' packaging/ducttape.desktop > "$root/usr/share/applications/ducttape.desktop"
    just _linux-share "$root/usr/share"
    install -m644 LICENSE.md "$root/usr/share/doc/ducttape/copyright"
    # The newest glibc symbol in the binary is the oldest glibc it runs on.
    libc="$(grep -aoE 'GLIBC_[0-9]+\.[0-9]+' target/release/ducttape | sed 's/GLIBC_//' | sort -Vu | tail -n 1)"
    sed -e "s|@VERSION@|$version|g" -e "s|@ARCH@|$arch|g" -e "s|@LIBC@|$libc|g" packaging/debian/control.in > "$root/DEBIAN/control"
    dpkg-deb -Zxz --build --root-owner-group "$root" "dist/ducttape_${version}_${arch}.deb"

# Build an Arch/Omarchy package.
package-arch:
    #!/usr/bin/env bash
    set -euo pipefail
    umask 022
    command -v makepkg >/dev/null 2>&1 || { echo "error: makepkg is required" >&2; exit 1; }
    [ "$(id -u)" -ne 0 ] || { echo "error: makepkg must not run as root" >&2; exit 1; }
    just build
    version="{{ version }}"
    arch="$(uname -m)"
    work="dist/arch/ducttape"
    rm -rf "$work"
    mkdir -p "$work"
    cp target/release/ducttape "$work/ducttape"
    sed 's|@EXEC@|ducttape|g' packaging/ducttape.desktop > "$work/ducttape.desktop"
    cp packaging/ducttape.svg packaging/icons/ducttape-*.svg packaging/icons/ducttape-*.png packaging/com.bespoke_code.ducttape.metainfo.xml "$work/"
    cp LICENSE.md "$work/LICENSE.md"
    sed -e "s|@VERSION@|$version|g" -e "s|@ARCH@|$arch|g" packaging/arch/PKGBUILD.in > "$work/PKGBUILD"
    # xz makes a smaller package than the zstd and gzip defaults.
    ( cd "$work" && PKGEXT=.pkg.tar.xz makepkg --force --nodeps --noconfirm )
    cp "$work"/ducttape-${version}-1-${arch}.pkg.tar.* dist/

# Build a macOS application bundle, installer package, disk image and zip archive.
package-macos:
    #!/usr/bin/env bash
    set -euo pipefail
    umask 022
    [ "$(uname -s)" = Darwin ] || { echo "error: macOS is required" >&2; exit 1; }
    just build
    version="{{ version }}"
    arch="$(uname -m)"
    app="dist/macos/ducttape.app"
    rm -rf "dist/macos"
    mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
    cp target/release/ducttape "$app/Contents/MacOS/ducttape"
    sed "s|@VERSION@|$version|g" packaging/macos/Info.plist.in > "$app/Contents/Info.plist"
    cp LICENSE.md packaging/icons/ducttape.icns "$app/Contents/Resources/"
    if [ -n "${CODESIGN_IDENTITY:-}" ]; then
        codesign --force --options runtime --timestamp --sign "$CODESIGN_IDENTITY" "$app"
    else
        codesign --force --sign - "$app"
    fi
    # The installer also links the command into the default PATH; dragging the
    # app out of the disk image cannot do that.
    root="dist/macos/root"
    ditto --noextattr "$app" "$root"
    # The package has only what is inside the app, so it cannot change the
    # owner or the permissions of /Applications.
    pkgbuild --root "$root" --install-location /Applications/ducttape.app \
        --scripts packaging/macos/scripts \
        --identifier com.bespoke-code.ducttape --version "$version" \
        "dist/ducttape-${version}-macos-${arch}.pkg"
    staging="dist/macos/dmg"
    mkdir -p "$staging"
    cp -R "$app" "$staging/"
    ln -s /Applications "$staging/Applications"
    hdiutil create -volname "ducttape" -srcfolder "$staging" -ov -format UDZO "dist/ducttape-${version}-macos-${arch}.dmg"
    ditto -c -k --keepParent "$app" "dist/ducttape-${version}-macos-${arch}.zip"

# Build a portable archive with the raw binary.
package-portable:
    #!/usr/bin/env bash
    set -euo pipefail
    umask 022
    just build
    version="{{ version }}"
    case "$(uname -s)" in
        Darwin) os="macos" ;;
        Linux) os="linux" ;;
        *) os="$(uname -s | tr '[:upper:]' '[:lower:]')" ;;
    esac
    arch="$(uname -m)"
    name="ducttape-${version}-${os}-${arch}"
    stage="dist/portable/$name"
    rm -rf "$stage"
    mkdir -p "$stage"
    cp target/release/ducttape "$stage/"
    cp README.md LICENSE.md "$stage/"
    tar -C "$stage" -czf "dist/$name.tar.gz" .

# Write SHA256SUMS for every release artifact in dist/.
checksums:
    #!/usr/bin/env bash
    set -euo pipefail
    mkdir -p dist
    cd dist
    rm -f SHA256SUMS
    if command -v sha256sum >/dev/null 2>&1; then
        find . -maxdepth 1 -type f ! -name SHA256SUMS -exec sha256sum {} + | sort -k2 > SHA256SUMS
    else
        find . -maxdepth 1 -type f ! -name SHA256SUMS -exec shasum -a 256 {} + | sort -k2 > SHA256SUMS
    fi

# Replaces only what an earlier install put there. Stops before any change
# when another program owns one of the paths.
# Install for the current user.
install prefix="":
    #!/usr/bin/env bash
    set -euo pipefail
    umask 022
    prefix="${1:-${PREFIX:-${HOME:?}/.local}}"
    exists() { [ -e "$1" ] || [ -L "$1" ]; }
    refuse() { echo "error: $1 is not from this installer; move it away first" >&2; exit 1; }
    case "$(uname -s)" in
        Darwin)
            app="${HOME:?}/Applications/ducttape.app"
            link="$prefix/bin/ducttape"
            if exists "$app"; then
                just _is-ducttape-app "$app" || refuse "$app"
            fi
            if exists "$link"; then
                [ "$(readlink "$link")" = "$app/Contents/MacOS/ducttape" ] || refuse "$link"
            fi
            just build
            rm -rf "$app"
            mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$prefix/bin"
            cp target/release/ducttape "$app/Contents/MacOS/ducttape"
            sed "s|@VERSION@|{{ version }}|g" packaging/macos/Info.plist.in > "$app/Contents/Info.plist"
            cp LICENSE.md packaging/icons/ducttape.icns "$app/Contents/Resources/"
            codesign --force --sign - "$app"
            ln -sf "$app/Contents/MacOS/ducttape" "$link"
            echo "Installed $app"
            echo "Linked $link"
            ;;
        Linux)
            bin="$prefix/bin"
            manifest="$prefix/share/doc/ducttape/installed.sha256"
            files=(
                bin/ducttape
                share/applications/ducttape.desktop
                share/icons/hicolor/scalable/apps/ducttape{,-dark,-clear-light,-clear-dark,-tinted-light,-tinted-dark}.svg
                share/icons/hicolor/{48x48,256x256}/apps/ducttape.png
                share/metainfo/com.bespoke_code.ducttape.metainfo.xml
                share/doc/ducttape/LICENSE.md
            )
            for file in "${files[@]}"; do
                if exists "$prefix/$file"; then
                    sum="$(cd "$prefix" && sha256sum -- "$file")" || refuse "$prefix/$file"
                    grep -qxF -- "$sum" "$manifest" 2>/dev/null || refuse "$prefix/$file"
                fi
            done
            # The folders that are missing now are ours to remove later.
            folders="$(cat "${manifest%/*}/installed.folders" 2>/dev/null || true)"
            for file in "${files[@]}"; do
                while [ "$file" != . ]; do
                    file="$(dirname "$file")"
                    [ -d "$prefix/$file" ] || folders+=$'\n'"$file"
                done
            done
            just build
            install -Dm755 target/release/ducttape "$bin/ducttape"
            mkdir -p "$prefix/share/applications" "$prefix/share/doc/ducttape"
            sed "s|@EXEC@|\"$bin/ducttape\"|g" packaging/ducttape.desktop > "$prefix/share/applications/ducttape.desktop"
            just _linux-share "$prefix/share"
            install -m644 LICENSE.md "$prefix/share/doc/ducttape/LICENSE.md"
            (cd "$prefix" && sha256sum -- "${files[@]}") > "$manifest"
            printf '%s\n' "$folders" | sed '/^$/d' | LC_ALL=C sort -u > "${manifest%/*}/installed.folders"
            just _linux-refresh "$prefix/share"
            echo "Installed $bin/ducttape"
            ;;
        *)
            echo "error: unsupported host: $(uname -s)" >&2
            exit 1
            ;;
    esac

# A real folder with our bundle identifier, not another app of the same name.
_is-ducttape-app app:
    #!/usr/bin/env bash
    [ -d "$1" ] && [ ! -L "$1" ] || exit 1
    [ "$(plutil -extract CFBundleIdentifier raw "$1/Contents/Info.plist" 2>/dev/null)" = com.bespoke-code.ducttape ]

# Deletes only what `just install` put there and nobody changed since.
# Remove the current user installation.
uninstall prefix="":
    #!/usr/bin/env bash
    set -euo pipefail
    prefix="${1:-${PREFIX:-${HOME:?}/.local}}"
    case "$(uname -s)" in
        Darwin)
            app="${HOME:?}/Applications/ducttape.app"
            link="$prefix/bin/ducttape"
            if [ "$(readlink "$link")" = "$app/Contents/MacOS/ducttape" ]; then
                rm "$link"
                echo "Removed $link"
            fi
            if just _is-ducttape-app "$app" 2>/dev/null; then
                rm -rf "$app"
                echo "Removed $app"
            fi
            ;;
        Linux)
            manifest="$prefix/share/doc/ducttape/installed.sha256"
            if [ ! -f "$manifest" ]; then
                echo "Nothing removed: $manifest is missing, so the installed files are unknown"
                exit 0
            fi
            while read -r sum file; do
                if (cd "$prefix" && echo "$sum  $file" | sha256sum --check --status 2>/dev/null); then
                    rm "$prefix/$file"
                    echo "Removed $prefix/$file"
                elif [ -e "$prefix/$file" ]; then
                    echo "Kept $prefix/$file: it changed after the installation"
                fi
            done < "$manifest"
            folders=()
            [ -f "${manifest%/*}/installed.folders" ] && mapfile -t folders < <(LC_ALL=C sort -r "${manifest%/*}/installed.folders")
            rm "$manifest"
            rm -f "${manifest%/*}/installed.folders"
            just _linux-refresh "$prefix/share"
            # rmdir removes only empty folders. The generated list of file types
            # does not count as content.
            for folder in ${folders[@]+"${folders[@]}"}; do
                [ "$folder" = . ] && folder="" || folder="/$folder"
                if [ "$folder" = /share/applications ] && [ "$(ls -A "$prefix$folder")" = mimeinfo.cache ]; then
                    rm "$prefix$folder/mimeinfo.cache"
                fi
                rmdir "$prefix$folder" 2>/dev/null || true
            done
            ;;
        *)
            echo "error: unsupported host: $(uname -s)" >&2
            exit 1
            ;;
    esac

# Remove generated release artifacts. Other files in dist/ stay.
clean-dist:
    rm -rf dist/deb dist/arch dist/portable dist/macos
    rm -f dist/ducttape-*.{pkg,dmg,zip,tar.gz} dist/ducttape-*.pkg.tar.* dist/ducttape_*.deb dist/SHA256SUMS
    rmdir dist 2>/dev/null || true

# Full local pipeline.
check: fmt-check lint test perf

# Check before every push; clean up merged pull requests after every pull.
install-hooks:
    git config core.hooksPath .githooks

# Remove the local branches and worktrees of merged pull requests.
clean-merged:
    #!/usr/bin/env bash
    set -uo pipefail
    command -v gh >/dev/null 2>&1 || { echo "clean-merged: gh is not installed" >&2; exit 0; }
    main="$(git symbolic-ref --short refs/remotes/origin/HEAD 2>/dev/null || echo origin/main)"
    main_tree="$(git rev-parse "$main^{tree}")"
    current="$(git branch --show-current)"
    gh pr list --state merged --limit 200 --json headRefName,headRefOid \
        --jq '.[] | "\(.headRefName) \(.headRefOid)"' 2>/dev/null |
    while read -r branch head; do
        tip="$(git rev-parse -q --verify "refs/heads/$branch")" || continue
        [ "$branch" = "$current" ] && continue
        # A squash merge leaves a different tip; then the branch must add nothing to main.
        if [ "$tip" != "$head" ]; then
            # A new branch that reuses the name is part of main and is kept.
            git merge-base --is-ancestor "$tip" "$main" && continue
            [ "$(git merge-tree --write-tree "$main" "$tip" 2>/dev/null)" = "$main_tree" ] || continue
        fi
        worktree="$(git worktree list --porcelain | awk -v ref="branch refs/heads/$branch" '/^worktree /{w=substr($0, 10)} $0 == ref {print w}')"
        if [ -n "$worktree" ]; then
            # Removing the folder would delete its ignored files too; only build output may go.
            git -C "$worktree" status --porcelain --ignored | grep -Eqv '^!! (target/|(.*/)?\.DS_Store)$' && continue
            git worktree remove "$worktree" || continue
        fi
        git branch -D "$branch"
    done
