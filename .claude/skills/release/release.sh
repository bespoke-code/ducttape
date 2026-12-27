#!/usr/bin/env bash
# Releases ducttape step by step. SKILL.md explains the order and what to ask.
# Works with the bash 3.2 of macOS.
set -euo pipefail

usage() {
    cat <<'EOF'
Usage: release.sh <step>
  check             Show what main would release and what blocks it. Changes nothing.
  bump <version>    Set a new version in Cargo.toml and Cargo.lock, for a pull request.
  trial             Build all packages of main on GitHub, without a release.
  tag <tag>         Tag main and push the tag. GitHub then builds a draft release.
  wait <tag>        Wait until GitHub has built the draft release.
  verify <tag>      Download the packages of the release and check them.
  publish <tag>     Verify the draft, then make it public.
  undo <tag>        Delete the draft and its tag. Refuses a published release.
EOF
}

die() { echo "error: $*" >&2; exit 1; }

require_tag() {
    [[ "${1:-}" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "give the tag, such as v0.1.0"
}

# Sets sha and version to those of main on GitHub.
load_main() {
    git fetch --quiet origin main
    sha="$(git rev-parse FETCH_HEAD)"
    version="$(git show "$sha:Cargo.toml" | awk -F'"' '/^version = / && !v {v=$2} END {print v}')"
    [ -n "$version" ] || die "no version in Cargo.toml on main"
}

remote_tag() { git ls-remote --tags origin "refs/tags/$1"; }

# Prints "draft" or "published" for each release of a tag.
release_states() {
    gh api --paginate "repos/$repo/releases" \
        --jq ".[] | select(.tag_name == \"$1\") | if .draft then \"draft\" else \"published\" end"
}

# passed_run <workflow> <event>: the newest run that passed for the commit in sha.
passed_run() {
    gh run list --repo "$repo" --workflow "$1" --event "$2" --commit "$sha" \
        --json databaseId,conclusion \
        --jq 'map(select(.conclusion == "success").databaseId) | max // empty'
}

succeeded() { [ -n "$(passed_run "$1" "$2")" ]; }

# Prints one line per blocker of a release of main.
blockers() {
    git cat-file -e "$sha:.github/workflows/release.yml" 2>/dev/null ||
        echo "main has no release workflow"
    git show "$sha:Cargo.lock" | grep -A1 '^name = "ducttape"$' | grep -qxF "version = \"$version\"" ||
        echo "Cargo.lock on main does not have version $version"
    succeeded ci.yml push || echo "CI has not passed on this commit of main"
    [ -z "$(remote_tag "v$version")" ] || echo "tag v$version exists on GitHub: bump the version"
    [ -z "$(release_states "v$version")" ] || echo "a release of v$version exists: bump the version"
}

check() {
    load_main
    echo "main:    $(git log -1 --format='%h %s' "$sha")"
    echo "version: $version"
    local found
    found="$(blockers)"
    if [ -n "$found" ]; then
        printf 'blocked: %s\n' "$found" >&2
        return 1
    fi
    if succeeded release.yml workflow_dispatch; then
        echo "next:    tag v$version"
    else
        echo "next:    trial (no trial run has passed on this commit)"
    fi
}

bump() {
    [[ "${1:-}" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "give the version, such as 0.2.0"
    local old
    old="$(awk -F'"' '/^version = / && !v {v=$2} END {print v}' Cargo.toml)"
    [ "$old" != "$1" ] && [ "$(printf '%s\n' "$old" "$1" | sort -V | tail -n 1)" = "$1" ] ||
        die "$1 is not newer than $old"
    NEW="$1" perl -pi -e 's/^version = "[^"]*"/version = "$ENV{NEW}"/ && $done++ unless $done' Cargo.toml
    cargo update --workspace --offline --quiet
    git diff --stat -- Cargo.toml Cargo.lock
}

# wait_run <event> <branch or tag> <only runs after this id>
wait_run() {
    local id="" try
    for try in $(seq 30); do
        id="$(gh run list --repo "$repo" --workflow release.yml --event "$1" --branch "$2" \
            --commit "$sha" --json databaseId --jq "map(.databaseId) | map(select(. > $3)) | max // empty")"
        [ -n "$id" ] && break
        sleep 4
    done
    [ -n "$id" ] || die "GitHub did not start the release workflow"
    echo "https://github.com/$repo/actions/runs/$id"
    gh run watch "$id" --repo "$repo" --interval 30 --exit-status >/dev/null ||
        die "the run failed: gh run view $id --repo $repo --log-failed"
    echo "The run passed."
}

trial() {
    load_main
    local last
    last="$(gh run list --repo "$repo" --workflow release.yml --limit 1 --json databaseId --jq '.[0].databaseId // 0')"
    gh workflow run release.yml --repo "$repo" --ref main >/dev/null
    wait_run workflow_dispatch main "$last"
}

tag() {
    require_tag "${1:-}"
    load_main
    [ "$1" = "v$version" ] || die "main has version $version, so the tag must be v$version"
    local found
    found="$(blockers)"
    [ -z "$found" ] || die "$found"
    succeeded release.yml workflow_dispatch || die "run the trial first: none has passed on this commit"
    if git rev-parse -q --verify "refs/tags/$1" >/dev/null; then
        die "a local tag $1 exists; look at it, then remove it with: git tag -d $1"
    fi
    # The pre-push hook checks only the commit on disk, so the push starts from
    # a clean checkout of main. It has its own build cache: tests keep the path
    # of their folder, and would look for this one after it is gone.
    checkout="$(mktemp -d)"
    trap 'git worktree remove --force "$checkout"' EXIT
    git worktree add --quiet --detach "$checkout" "$sha"
    git tag -a "$1" "$sha" -m "ducttape $version"
    if ! git -C "$checkout" push origin "refs/tags/$1"; then
        git tag -d "$1" >/dev/null
        die "the push failed, so the tag was not created"
    fi
}

# Sets sha to the commit that a pushed tag points at.
load_tag() {
    require_tag "${1:-}"
    [ -n "$(remote_tag "$1")" ] || die "tag $1 is not on GitHub"
    git fetch --quiet origin "refs/tags/$1"
    sha="$(git rev-parse 'FETCH_HEAD^{commit}')"
}

wait_tag() {
    load_tag "${1:-}"
    wait_run push "$1" 0
}

verify() {
    load_tag "${1:-}"
    local folder="dist/release-$1" file states
    states="$(release_states "$1")"
    [ "$(printf '%s' "$states" | grep -c .)" -eq 1 ] || die "expected one release of $1, found: ${states:-none}"
    rm -rf "$folder"
    mkdir -p "$folder"
    gh release download "$1" --repo "$repo" --dir "$folder"
    # The trial built the same commit, so the release must hold the same files.
    trial_run="$(passed_run release.yml workflow_dispatch)"
    [ -n "$trial_run" ] || die "no trial run has passed on the commit of $1"
    trial_files="$(mktemp -d)"
    trap 'rm -rf "$trial_files"' EXIT
    gh run download "$trial_run" --repo "$repo" --dir "$trial_files"
    { echo SHA256SUMS; find "$trial_files" -type f -exec basename {} \;; } | LC_ALL=C sort |
        diff - <(cd "$folder" && LC_ALL=C ls) ||
        die "the release and the trial hold different files (< only trial, > only release)"
    (cd "$folder" && shasum -a 256 --check --quiet SHA256SUMS) || die "a checksum does not match"
    for file in "$folder"/*; do
        [ "${file##*/}" != SHA256SUMS ] || continue
        grep -qF -- "${file##*/}" "$folder/SHA256SUMS" || die "${file##*/} has no checksum"
        gh attestation verify "$file" --repo "$repo" --source-ref "refs/tags/$1" \
            --signer-workflow "$repo/.github/workflows/release.yml" >/dev/null ||
            die "${file##*/} has no valid attestation"
        echo "ok: ${file##*/} ($(($(wc -c < "$file") / 1000)) kB)"
    done
    echo "$states: the files are in $folder"
}

publish() {
    require_tag "${1:-}"
    [ "$(release_states "$1")" = draft ] || die "$1 has no single draft release"
    verify "$1"
    gh release edit "$1" --repo "$repo" --verify-tag --draft=false --latest
}

undo() {
    require_tag "${1:-}"
    local states
    states="$(release_states "$1")"
    case "$states" in
        *published*) die "$1 is published; release a new version instead" ;;
        draft) gh release delete "$1" --repo "$repo" --yes ;;
        "") ;;
        *) die "$1 has more than one draft; delete the wrong ones on GitHub first" ;;
    esac
    if [ -n "$(remote_tag "$1")" ]; then
        git push origin --delete "refs/tags/$1"
    fi
    if git rev-parse -q --verify "refs/tags/$1" >/dev/null; then
        git tag -d "$1"
    fi
}

cd "$(git rev-parse --show-toplevel)"
repo="$(gh repo view --json nameWithOwner --jq .nameWithOwner)"
step="${1:-}"
[ $# -eq 0 ] || shift
case "$step" in
    check | bump | trial | tag | verify | publish | undo) "$step" "$@" ;;
    wait) wait_tag "$@" ;;
    *) usage; [ -z "$step" ] || exit 2 ;;
esac
