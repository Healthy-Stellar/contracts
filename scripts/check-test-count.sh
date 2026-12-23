#!/usr/bin/env bash
# Non-Zero Test Count Guard.
#
# Fails when a workspace crate that contains tests either does not compile or
# reports 0 passed tests. Package names come from `cargo metadata` (Cargo
# package names are case-sensitive, e.g. the root crate is `Contracts`, not
# `contracts`), so every crate is tested under its real name.
#
# A crate "contains tests" when any .rs file under its own src/ or tests/
# directory has a #[test] attribute. Passed counts are summed over every
# `test result:` line cargo prints for the crate (lib, integration tests,
# ...), not just the first one.
set -uo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "${SCRIPT_DIR}/.." && pwd)"
cd "$REPO_ROOT"

# Prints "<package name>\t<package dir>" for every workspace member.
list_packages() {
    cargo metadata --locked --no-deps --format-version 1 | python3 -c '
import json, os, sys
meta = json.load(sys.stdin)
members = set(meta["workspace_members"])
for pkg in meta["packages"]:
    if pkg["id"] in members:
        print(pkg["name"] + "\t" + os.path.dirname(pkg["manifest_path"]))
'
}

has_tests() {
    local dir="$1"
    local search=()
    [[ -d "$dir/src" ]] && search+=("$dir/src")
    [[ -d "$dir/tests" ]] && search+=("$dir/tests")
    [[ ${#search[@]} -eq 0 ]] && return 1
    grep -rqsE --include='*.rs' '#\[test\]' "${search[@]}"
}

if ! PACKAGES="$(list_packages)"; then
    echo "::error::cargo metadata failed; cannot list workspace packages."
    exit 1
fi

FAIL=0
CHECKED=0
SUMMARY=""

while IFS=$'\t' read -r crate dir; do
    [[ -z "$crate" ]] && continue
    if ! has_tests "$dir"; then
        echo "Skipping $crate: no #[test] under ${dir#"$REPO_ROOT"/}/src or tests"
        continue
    fi
    CHECKED=$((CHECKED + 1))

    echo "::group::cargo test -p $crate"
    OUT="$(cargo test --locked -p "$crate" 2>&1)"
    STATUS=$?
    echo "$OUT"
    echo "::endgroup::"

    RESULTS="$(printf '%s\n' "$OUT" | grep -E '^test result: ' || true)"
    PASSED="$(printf '%s\n' "$RESULTS" | grep -oE '[0-9]+ passed' | grep -oE '[0-9]+' | awk '{s += $1} END {print s + 0}')"
    FAILED="$(printf '%s\n' "$RESULTS" | grep -oE '[0-9]+ failed' | grep -oE '[0-9]+' | awk '{s += $1} END {print s + 0}')"

    if [[ -z "$RESULTS" ]]; then
        if [[ $STATUS -ne 0 ]]; then
            echo "::error::crate $crate failed to compile its tests (cargo exit $STATUS); no test result was reported."
            SUMMARY="${SUMMARY}${crate}: COMPILE FAILURE\n"
        else
            echo "::error::crate $crate has tests but cargo reported no test result."
            SUMMARY="${SUMMARY}${crate}: no test result\n"
        fi
        FAIL=1
    elif [[ $STATUS -ne 0 ]]; then
        echo "::error::crate $crate: ${FAILED} test(s) failed (${PASSED} passed)."
        SUMMARY="${SUMMARY}${crate}: ${PASSED} passed, ${FAILED} failed\n"
        FAIL=1
    elif [[ "$PASSED" -eq 0 ]]; then
        echo "::error::crate $crate has tests but reported 0 passed tests."
        SUMMARY="${SUMMARY}${crate}: 0 passed\n"
        FAIL=1
    else
        SUMMARY="${SUMMARY}${crate}: ${PASSED} passed\n"
    fi
done <<< "$PACKAGES"

echo
echo "Test count summary (${CHECKED} crates with tests):"
printf '%b' "$SUMMARY"

if [[ $CHECKED -eq 0 ]]; then
    echo "::error::No workspace crate with tests was found."
    exit 1
fi

exit $FAIL
