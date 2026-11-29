#!/bin/sh
# Installs the Cheby toolchain from the repository's GitHub Releases (D-2121).
#
#   curl -fsSL https://github.com/cheby-lang/cheby/releases/latest/download/install.sh | sh
#
# Options, after `sh -s --` when the script is piped:
#
#   --nightly          the newest nightly instead of the newest stable release
#   --version VERSION  that stable release, such as 0.1.0
#   --no-modify-path   do not add the directory to PATH in the shell's startup file
#
# CHEBY_HOME, by default ~/.cheby, is where the toolchain goes, as
# $CHEBY_HOME/bin/cheby. CHEBY_RELEASES_URL replaces
# https://github.com/cheby-lang/cheby/releases, for tests. To uninstall,
# delete $CHEBY_HOME and the line this script added to the startup file.

set -eu

releases=${CHEBY_RELEASES_URL:-https://github.com/cheby-lang/cheby/releases}
home=${CHEBY_HOME:-$HOME/.cheby}
channel=stable
version=
modify_path=yes

say() {
  printf '%s\n' "$*"
}

fail() {
  printf 'error: %s\n' "$*" >&2
  exit 1
}

usage() {
  cat <<'EOF'
Installs the Cheby toolchain into $CHEBY_HOME/bin, by default ~/.cheby/bin.

  --nightly          the newest nightly instead of the newest stable release
  --version VERSION  that stable release, such as 0.1.0
  --no-modify-path   do not add the directory to PATH in the shell's startup file
EOF
}

while [ $# -gt 0 ]; do
  case $1 in
    --nightly) channel=nightly ;;
    --version)
      [ $# -ge 2 ] || fail "--version needs a version, such as 0.1.0"
      version=${2#v}
      shift
      ;;
    --version=*)
      version=${1#--version=}
      version=${version#v}
      ;;
    --no-modify-path) modify_path=no ;;
    -h | --help)
      usage
      exit 0
      ;;
    *) fail "unknown option \`$1\`; the options are --nightly, --version VERSION and --no-modify-path" ;;
  esac
  shift
done
if [ "$channel" = nightly ] && [ -n "$version" ]; then
  fail "--nightly and --version cannot be used together"
fi

# The archive for this machine (D-2114, D-2119).
case $(uname -s) in
  Darwin) os=apple-darwin ;;
  Linux) os=unknown-linux-gnu ;;
  *) fail "there is no release for $(uname -s): releases are for macOS on Apple silicon and for Linux on x86-64 and aarch64" ;;
esac
case $(uname -m) in
  arm64 | aarch64) arch=aarch64 ;;
  x86_64 | amd64) arch=x86_64 ;;
  *) fail "there is no release for $(uname -m): releases are for macOS on Apple silicon and for Linux on x86-64 and aarch64" ;;
esac
if [ "$os" = apple-darwin ] && [ "$arch" = x86_64 ]; then
  # A shell under Rosetta reports x86_64 on Apple silicon, where the
  # aarch64 binary runs natively.
  if [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || true)" = 1 ]; then
    arch=aarch64
  else
    fail "macOS on Intel is not supported; releases are for macOS on Apple silicon"
  fi
fi
if [ "$os" = unknown-linux-gnu ]; then
  glibc=$(getconf GNU_LIBC_VERSION 2>/dev/null || true)
  case $glibc in
    "glibc "*)
      glibc=${glibc#glibc }
      major=${glibc%%.*}
      minor=${glibc#*.}
      minor=${minor%%.*}
      if [ "$major" -lt 2 ] || { [ "$major" -eq 2 ] && [ "$minor" -lt 28 ]; }; then
        fail "this system has glibc $glibc, and the release needs glibc 2.28 or newer"
      fi
      ;;
    *) fail "the release needs glibc 2.28 or newer, and this system has none (systems with musl, such as Alpine, are not supported)" ;;
  esac
fi
target=$arch-$os
asset=cheby-$target.tar.gz
if [ -n "$version" ]; then
  base=$releases/download/v$version
elif [ "$channel" = nightly ]; then
  base=$releases/download/nightly
else
  base=$releases/latest/download
fi

for tool in curl tar; do
  command -v "$tool" >/dev/null 2>&1 || fail "the installer needs \`$tool\` on PATH"
done
tmp=$(mktemp -d "${TMPDIR:-/tmp}/cheby-install.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
trap 'exit 1' HUP INT TERM

download() {
  curl --fail --silent --show-error --location --retry 2 --output "$2" "$1" ||
    fail "cannot download $1"
}

say "downloading $base/$asset"
download "$base/$asset" "$tmp/$asset"
download "$base/SHA256SUMS" "$tmp/SHA256SUMS"
expected=$(awk -v asset="$asset" '$2 == asset || $2 == "*" asset { print $1 }' "$tmp/SHA256SUMS")
[ -n "$expected" ] || fail "the release's SHA256SUMS has no line for $asset"
if command -v sha256sum >/dev/null 2>&1; then
  actual=$(sha256sum "$tmp/$asset" | awk '{ print $1 }')
elif command -v shasum >/dev/null 2>&1; then
  actual=$(shasum -a 256 "$tmp/$asset" | awk '{ print $1 }')
else
  fail "the installer needs \`sha256sum\` or \`shasum\` on PATH to check the download"
fi
[ "$actual" = "$expected" ] || fail "the downloaded $asset does not match its sum in the release's SHA256SUMS"

mkdir "$tmp/unpacked"
tar -xzf "$tmp/$asset" -C "$tmp/unpacked"
new=
for candidate in "$tmp"/unpacked/cheby-*/bin/cheby; do
  new=$candidate
done
if [ -z "$new" ] || [ ! -f "$new" ]; then
  fail "the release's archive holds no bin/cheby"
fi
"$new" --version >/dev/null 2>&1 || fail "the downloaded cheby does not run on this system"

# Into place with a rename, so a running cheby keeps its old file.
bin=$home/bin
mkdir -p "$bin"
cp "$new" "$bin/.cheby.new.$$"
chmod 755 "$bin/.cheby.new.$$"
mv -f "$bin/.cheby.new.$$" "$bin/cheby"
say "installed $("$bin/cheby" --version) as $bin/cheby"

case :${PATH:-}: in
  *:"$bin":*) on_path=yes ;;
  *) on_path=no ;;
esac
if [ "$on_path" = no ]; then
  if [ "$modify_path" = yes ]; then
    case $(basename "${SHELL:-sh}") in
      zsh)
        rc=$HOME/.zshrc
        line="export PATH=\"$bin:\$PATH\""
        ;;
      bash)
        rc=$HOME/.bashrc
        line="export PATH=\"$bin:\$PATH\""
        ;;
      fish)
        rc=$HOME/.config/fish/conf.d/cheby.fish
        line="fish_add_path \"$bin\""
        ;;
      *)
        rc=$HOME/.profile
        line="export PATH=\"$bin:\$PATH\""
        ;;
    esac
    if [ -f "$rc" ] && grep -Fq "$bin" "$rc"; then
      say "$rc already puts $bin on PATH; open a new shell to use cheby"
    else
      mkdir -p "$(dirname "$rc")"
      printf '\n# The Cheby toolchain (install.sh)\n%s\n' "$line" >>"$rc"
      say "added $bin to PATH in $rc; open a new shell, or run: $line"
    fi
  else
    say "$bin is not on PATH; add it to use cheby"
  fi
fi

if ! command -v cc >/dev/null 2>&1; then
  say "warning: there is no cc on PATH, and cheby build needs a C compiler to link executables"
  say "         (on macOS: xcode-select --install; on Linux: install gcc or clang)"
fi
say "run \`cheby new hello\` to start a package, and \`cheby guide\` for what differs from other languages"
