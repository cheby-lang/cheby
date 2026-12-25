#!/bin/sh
# Publishes a nightly: replaces the assets of the prerelease `nightly` and
# moves its tag (D-2120, D-3252, D-3253). The job `publish` of
# .github/workflows/release.yml runs it, with `gh` signed in.
#
#   publish-nightly.sh ASSETS SHA NOTES
#
# ASSETS is the directory of the release's files, SHA the commit they were
# built from, and NOTES the text of the release. GITHUB_REPOSITORY names the
# repository.
#
# Someone may install or update at any moment, and the script may end at any
# call, so its order is this:
#
# 1. The packs, under their own names, which hold their sums. A `cheby`
#    fetches them from here, so they come before it (D-3192).
# 2. Every other file, as `new-<name>`. Until all are there, the release is
#    the earlier nightly, whole.
# 3. For each of these files, the old one is deleted and the new one renamed,
#    SHA256SUMS and version.txt last. This takes seconds. Meanwhile an
#    installer or `cheby self update` may find a file missing or a sum wrong,
#    and then it changes nothing.
# 4. The notes, and then the tag. The job `plan` skips a commit that the tag
#    names, so a nightly that was not finished is made again.
# 5. The packs that no nightly needs any more are deleted. A pack that this
#    nightly replaces gets the date in its label, and goes once that date is
#    more than 30 days old.
#
# NIGHTLY_TODAY, a date such as 2026-12-25, and NIGHTLY_PAUSE, the seconds
# before another try, are for the tests.

set -eu

assets=$1
sha=$2
notes=$3
today=${NIGHTLY_TODAY:-$(date -u +%Y-%m-%d)}
tab=$(printf '\t')

if ! gh release view nightly >/dev/null 2>&1; then
  gh release create nightly "$assets"/* --prerelease --target "$sha" --title Nightly --notes "$notes"
  exit
fi

staged=$(mktemp -d "${TMPDIR:-/tmp}/cheby-nightly.XXXXXX")
trap 'rm -rf "$staged"' EXIT
trap 'exit 1' HUP INT TERM

# A line for each asset of the release: its address in GitHub's API, its name,
# its state, which is `uploaded` for a whole one, and its label.
list() {
  gh api "repos/$GITHUB_REPOSITORY/releases/tags/nightly" \
    --jq '.assets[] | [.url, .name, .state, .label] | @tsv'
}

# The address of the asset NAME in $listed, or nothing.
address() {
  printf '%s\n' "$listed" | awk -F "$tab" -v name="$1" '$2 == name { print $1 }'
}

# Puts `new-NAME` in the place of NAME. A try that failed half-way leaves the
# rest to the next.
swap_once() {
  listed=$(list) || return 1
  new=$(address "new-$1")
  old=$(address "$1")
  if [ -z "$new" ]; then
    [ -n "$old" ]
    return
  fi
  if [ -n "$old" ]; then
    gh api -X DELETE "$old" >/dev/null || return 1
  fi
  gh api -X PATCH "$new" -f "name=$1" >/dev/null
}

swap() {
  for _ in 1 2 3; do
    if swap_once "$1"; then
      return
    fi
    sleep "${NIGHTLY_PAUSE:-5}"
  done
  printf 'error: cannot put the new %s in its place; run this job again\n' "$1" >&2
  exit 1
}

listed=$(list)
for file in "$assets"/*; do
  name=${file##*/}
  case $name in
    pack-*)
      # The same bytes have the same name.
      state=$(printf '%s\n' "$listed" | awk -F "$tab" -v name="$name" '$2 == name { print $3 }')
      if [ "$state" != uploaded ]; then
        gh release upload nightly "$file" --clobber
      fi
      ;;
    *) cp "$file" "$staged/new-$name" ;;
  esac
done
gh release upload nightly "$staged"/new-* --clobber

for file in "$assets"/*; do
  name=${file##*/}
  case $name in
    pack-* | SHA256SUMS | version.txt) ;;
    *) swap "$name" ;;
  esac
done
swap SHA256SUMS
swap version.txt

gh release edit nightly --notes "$notes"
gh api -X PATCH "repos/$GITHUB_REPOSITORY/git/refs/tags/nightly" -f "sha=$sha" -F force=true >/dev/null

oldest=$(date -u -d "$today - 30 days" +%Y%m%d)
listed=$(list)
while IFS=$tab read -r url name state label; do
  case $name in
    pack-*) ;;
    *) continue ;;
  esac
  if [ -f "$assets/$name" ]; then
    # In use, perhaps again.
    if [ -n "$label" ]; then
      gh api -X PATCH "$url" -f label= >/dev/null
    fi
    continue
  fi
  replaced=${label##*, replaced on }
  if [ "$state" != uploaded ]; then
    gh api -X DELETE "$url" >/dev/null
  elif [ "$replaced" = "$label" ]; then
    gh api -X PATCH "$url" -f "label=$name, replaced on $today" >/dev/null
  elif [ "$(printf '%s' "$replaced" | tr -d -)" -lt "$oldest" ]; then
    gh api -X DELETE "$url" >/dev/null
  fi
done <<EOF
$listed
EOF
