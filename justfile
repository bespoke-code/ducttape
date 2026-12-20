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
    image=scan-to-img-mutants
    checkout="$(printf %s "$PWD" | shasum | cut -c1-8)"
    crates=(stitch-domain stitch-application stitch-vision stitch-imaging stitch-ui-core scan-to-img)
    if [ $# -gt 0 ] && [[ "$1" == -* ]]; then
        crates=(all)
    elif [ $# -gt 0 ]; then
        crates=()
        for crate in "$@"; do
            case "$crate" in
                app) crates+=(scan-to-img) ;;
                stitch-*|scan-to-img) crates+=("$crate") ;;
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
    volume scan-to-img-cargo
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
    docker run --rm --user "$user" -v "$PWD:/src:ro" -v scan-to-img-cargo:/cargo -w /src \
        "$image" cargo fetch --locked --quiet
    # mutate <name> <output folder> <cargo-mutants arguments...>
    mutate() {
        local name="$1" work="scan-to-img-work-$checkout-$1" out="$2"
        shift 2
        volume "$work"
        mkdir -p "$out"
        docker run --rm --label "$image=$checkout-$name" --read-only --network none --cap-drop ALL \
            --security-opt no-new-privileges --user "$user" \
            -e HOME=/work -e TMPDIR=/work -e CARGO_NET_OFFLINE=true -e CARGO_BUILD_JOBS=2 \
            -v "$PWD:/src:ro" -v "$PWD/$out:/out" \
            -v scan-to-img-cargo:/cargo -v "$work:/work" -w /src \
            "$image" cargo mutants --output /out "$@"
    }
    for crate in "${crates[@]}"; do
        volumes+=("scan-to-img-work-$checkout-$crate")
        volume "scan-to-img-work-$checkout-$crate"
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
    docker container prune -f --filter label=scan-to-img-mutants >/dev/null
    for work in $(docker volume ls -q --filter name=scan-to-img-work); do
        docker volume rm "$work" >/dev/null 2>&1 || true
    done

# Run every check, then the mutation tests. Not part of the push hook.
test-everything: check test-mutants

# Build the release binary for the host.
build:
    cargo build --release --locked -p scan-to-img

# Build the release binary for an explicit Rust target triple.
build-target target:
    cargo build --release --locked --target {{ target }} -p scan-to-img

# Run the application. Skips release LTO for fast rebuilds.
run:
    cargo run --profile fast -p scan-to-img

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

# Build an Ubuntu/Debian package.
package-deb:
    #!/usr/bin/env bash
    set -euo pipefail
    umask 022
    command -v dpkg-deb >/dev/null 2>&1 || { echo "error: dpkg-deb is required" >&2; exit 1; }
    just build
    version="{{ version }}"
    arch="$(dpkg --print-architecture)"
    root="dist/deb/scan-to-img_${version}_${arch}"
    rm -rf "$root"
    install -Dm755 target/release/scan-to-img "$root/usr/bin/scan-to-img"
    mkdir -p "$root/usr/share/applications" "$root/usr/share/icons/hicolor/scalable/apps" "$root/usr/share/doc/scan-to-img" "$root/DEBIAN"
    sed 's|@EXEC@|scan-to-img|g' packaging/scan-to-img.desktop > "$root/usr/share/applications/scan-to-img.desktop"
    install -m644 packaging/scan-to-img.svg "$root/usr/share/icons/hicolor/scalable/apps/scan-to-img.svg"
    install -m644 LICENSE.md "$root/usr/share/doc/scan-to-img/copyright"
    sed -e "s|@VERSION@|$version|g" -e "s|@ARCH@|$arch|g" packaging/debian/control.in > "$root/DEBIAN/control"
    dpkg-deb --build --root-owner-group "$root" "dist/scan-to-img_${version}_${arch}.deb"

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
    work="dist/arch/scan-to-img"
    rm -rf "$work"
    mkdir -p "$work"
    cp target/release/scan-to-img "$work/scan-to-img"
    sed 's|@EXEC@|scan-to-img|g' packaging/scan-to-img.desktop > "$work/scan-to-img.desktop"
    cp packaging/scan-to-img.svg "$work/scan-to-img.svg"
    cp LICENSE.md "$work/LICENSE.md"
    sed -e "s|@VERSION@|$version|g" -e "s|@ARCH@|$arch|g" packaging/arch/PKGBUILD.in > "$work/PKGBUILD"
    ( cd "$work" && makepkg --force --nodeps --noconfirm )
    cp "$work"/scan-to-img-${version}-1-${arch}.pkg.tar.* dist/

# Build a macOS application bundle, disk image and zip archive.
package-macos:
    #!/usr/bin/env bash
    set -euo pipefail
    umask 022
    [ "$(uname -s)" = Darwin ] || { echo "error: macOS is required" >&2; exit 1; }
    just build
    version="{{ version }}"
    arch="$(uname -m)"
    app="dist/macos/Scan to Image.app"
    rm -rf "dist/macos"
    mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
    cp target/release/scan-to-img "$app/Contents/MacOS/scan-to-img"
    sed "s|@VERSION@|$version|g" packaging/macos/Info.plist.in > "$app/Contents/Info.plist"
    cp LICENSE.md "$app/Contents/Resources/LICENSE.md"
    if [ -n "${CODESIGN_IDENTITY:-}" ]; then
        codesign --force --options runtime --timestamp --sign "$CODESIGN_IDENTITY" "$app"
    else
        codesign --force --sign - "$app"
    fi
    staging="dist/macos/dmg"
    mkdir -p "$staging"
    cp -R "$app" "$staging/"
    ln -s /Applications "$staging/Applications"
    hdiutil create -volname "Scan to Image" -srcfolder "$staging" -ov -format UDZO "dist/scan-to-img-${version}-macos-${arch}.dmg"
    ditto -c -k --keepParent "$app" "dist/scan-to-img-${version}-macos-${arch}.zip"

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
    name="scan-to-img-${version}-${os}-${arch}"
    stage="dist/portable/$name"
    rm -rf "$stage"
    mkdir -p "$stage"
    cp target/release/scan-to-img "$stage/"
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

# Install for the current user.
install prefix="":
    #!/usr/bin/env bash
    set -euo pipefail
    umask 022
    just build
    prefix="${1:-${PREFIX:-$HOME/.local}}"
    case "$(uname -s)" in
        Darwin)
            app="$HOME/Applications/Scan to Image.app"
            rm -rf "$app" "$HOME/Applications/Scan to image.app"
            mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$prefix/bin"
            cp target/release/scan-to-img "$app/Contents/MacOS/scan-to-img"
            sed "s|@VERSION@|{{ version }}|g" packaging/macos/Info.plist.in > "$app/Contents/Info.plist"
            cp LICENSE.md "$app/Contents/Resources/LICENSE.md"
            codesign --force --sign - "$app"
            ln -sf "$app/Contents/MacOS/scan-to-img" "$prefix/bin/scan-to-img"
            echo "Installed $app"
            echo "Linked $prefix/bin/scan-to-img"
            ;;
        Linux)
            bin="$prefix/bin"
            install -Dm755 target/release/scan-to-img "$bin/scan-to-img"
            mkdir -p "$prefix/share/applications" "$prefix/share/icons/hicolor/scalable/apps" "$prefix/share/doc/scan-to-img"
            sed "s|@EXEC@|\"$bin/scan-to-img\"|g" packaging/scan-to-img.desktop > "$prefix/share/applications/scan-to-img.desktop"
            install -m644 packaging/scan-to-img.svg "$prefix/share/icons/hicolor/scalable/apps/scan-to-img.svg"
            install -m644 LICENSE.md "$prefix/share/doc/scan-to-img/LICENSE.md"
            command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$prefix/share/applications" >/dev/null 2>&1 || true
            command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -f -t "$prefix/share/icons/hicolor" >/dev/null 2>&1 || true
            echo "Installed $bin/scan-to-img"
            ;;
        *)
            echo "error: unsupported host: $(uname -s)" >&2
            exit 1
            ;;
    esac

# Remove the current user installation.
uninstall prefix="":
    #!/usr/bin/env bash
    set -euo pipefail
    prefix="${1:-${PREFIX:-$HOME/.local}}"
    case "$(uname -s)" in
        Darwin)
            rm -rf "$HOME/Applications/Scan to Image.app" "$HOME/Applications/Scan to image.app"
            rm -f "$prefix/bin/scan-to-img"
            ;;
        Linux)
            rm -f "$prefix/bin/scan-to-img"
            rm -f "$prefix/share/applications/scan-to-img.desktop"
            rm -f "$prefix/share/icons/hicolor/scalable/apps/scan-to-img.svg"
            rm -f "$prefix/share/doc/scan-to-img/LICENSE.md"
            rmdir "$prefix/share/doc/scan-to-img" 2>/dev/null || true
            ;;
        *)
            echo "error: unsupported host: $(uname -s)" >&2
            exit 1
            ;;
    esac

# Remove generated release artifacts.
clean-dist:
    rm -rf dist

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
