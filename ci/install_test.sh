#!/bin/sh
# Pins install.sh's behavior against releases made in a temporary folder:
# each platform's archive is found and installed, a shell under Rosetta gets
# the Apple silicon one, a newer one replaces an install, a mismatched sum
# installs nothing and leaves an install as it was, an unsupported system is
# named, and the PATH line is printed only when needed and names a file the
# shell reads.
# Runs from the repository's root, as CI runs it.

set -eu

root=$(pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
failures=0

check() {
	if [ "$2" = "$3" ]; then
		printf 'ok   %s\n' "$1"
	else
		printf 'FAIL %s\n  expected: %s\n  got:      %s\n' "$1" "$3" "$2"
		failures=$((failures + 1))
	fi
}

# A release of version $1 for target $2 in folder $3: an archive holding a
# stand-in openclank that prints its version, and SHA256SUMS.
release() {
	mkdir -p "$3/staging"
	printf '#!/bin/sh\necho "openclank %s"\n' "$1" >"$3/staging/openclank"
	chmod 755 "$3/staging/openclank"
	archive=openclank-$1-$2.tar.gz
	tar -czf "$3/$archive" -C "$3/staging" openclank
	rm -r "$3/staging"
	(cd "$3" && sha256sum "$archive" >SHA256SUMS)
}

# A uname that reports system $1 and machine $2, first on PATH, beside a
# sysctl that prints $3 when it is given.
pretend() {
	mkdir -p "$work/uname"
	printf '#!/bin/sh\ncase "$1" in -s) echo %s ;; -m) echo %s ;; esac\n' "$1" "$2" >"$work/uname/uname"
	chmod 755 "$work/uname/uname"
	rm -f "$work/uname/sysctl"
	if [ -n "${3:-}" ]; then
		printf '#!/bin/sh\necho %s\n' "$3" >"$work/uname/sysctl"
		chmod 755 "$work/uname/sysctl"
	fi
}

# Runs install.sh from release folder $1 into $2, with PATH $3.
install() {
	env HOME="$work/home" SHELL=/bin/bash PATH="$3" \
		OPENCLANK_DOWNLOAD_URL="file://$1" OPENCLANK_INSTALL_DIR="$2" \
		sh "$root/install.sh" 2>&1
}

mkdir -p "$work/home"
system_path=$work/uname:$PATH

for platform in \
	"Linux x86_64 x86_64-unknown-linux-musl" \
	"Linux aarch64 aarch64-unknown-linux-musl" \
	"Darwin arm64 aarch64-apple-darwin" \
	"Darwin x86_64 x86_64-apple-darwin 0" \
	"Darwin x86_64 aarch64-apple-darwin 1"; do
	set -- $platform
	pretend "$1" "$2" "${4:-}"
	release 1.0.0 "$3" "$work/$3"
	bin=$work/bin-$1-$2-${4:-}
	out=$(install "$work/$3" "$bin" "$system_path") || true
	check "$1 $2${4:+ with proc_translated $4} installs $3" "$("$bin/openclank")" "openclank 1.0.0"
done

# A PATH with the tools install.sh runs but no sysctl.
mkdir "$work/tools"
for tool in sh curl grep sha256sum mkdir tar gzip cp chmod mv mktemp rm; do
	ln -s "$(command -v "$tool")" "$work/tools/$tool"
done
pretend Darwin x86_64
out=$(install "$work/x86_64-apple-darwin" "$work/bin-no-sysctl" "$work/uname:$work/tools") || true
check "Darwin x86_64 without sysctl installs x86_64-apple-darwin" \
	"$("$work/bin-no-sysctl/openclank")" "openclank 1.0.0"

pretend Linux x86_64
target=x86_64-unknown-linux-musl
bin=$work/bin
release 1.0.0 $target "$work/one"
release 2.0.0 $target "$work/two"
out=$(install "$work/one" "$bin" "$system_path")
check "a first install says what it installed" "$(echo "$out" | head -n 1)" "Installed openclank 1.0.0 in $bin"
check "a folder off PATH gets the line to add it" "$(echo "$out" | sed -n 3p)" \
	"  echo 'export PATH=\"$bin:\$PATH\"' >> ~/.bashrc"
check "the line is said to need a new window" "$(echo "$out" | sed -n 4p)" \
	"It takes effect in a new terminal window."
out=$(install "$work/two" "$bin" "$bin:$system_path")
check "a newer release replaces the install" "$("$bin/openclank")" "openclank 2.0.0"
check "a folder on PATH gets no line" "$(echo "$out" | wc -l | tr -d ' ')" "1"

mkdir "$work/bad"
release 3.0.0 $target "$work/bad"
# The archive changes after it was summed.
printf x >>"$work/bad/openclank-3.0.0-$target.tar.gz"
status=0
out=$(install "$work/bad" "$bin" "$system_path") || status=$?
check "a mismatched sum fails" "$status" "1"
check "a mismatched sum keeps the install as it was" "$("$bin/openclank")" "openclank 2.0.0"
status=0
install "$work/bad" "$work/fresh" "$system_path" >/dev/null || status=$?
check "a mismatched sum installs nothing" "$status $(ls -A "$work/fresh" 2>/dev/null | wc -l | tr -d ' ')" "1 0"

# With no startup file, then with each one a login bash reads before the last.
release 1.0.0 x86_64-apple-darwin "$work/mac"
pretend Darwin x86_64
for file in .profile .bash_login .bash_profile; do
	[ "$file" = .profile ] || touch "$work/home/$file"
	out=$(install "$work/mac" "$work/bin-mac" "$system_path")
	check "bash on macOS gets the line for ~/$file" "$(echo "$out" | sed -n 3p)" \
		"  echo 'export PATH=\"$work/bin-mac:\$PATH\"' >> ~/$file"
done

# A ~/.profile that adds ~/.local/bin, as Debian's does.
echo 'PATH="$HOME/.local/bin:$PATH"' >"$work/home/.profile"
out=$(install "$work/mac" "$work/home/.local/bin" "$system_path")
check "macOS isn't told to log in again" "$(echo "$out" | sed -n 5p)" ""
pretend Linux x86_64
out=$(install "$work/one" "$work/home/.local/bin" "$system_path")
check "Linux is told logging in again also works" "$(echo "$out" | sed -n 5p)" \
	"Logging in again also works, since ~/.profile adds it once it exists."

pretend Plan9 mips
status=0
out=$(install "$work/one" "$work/none" "$system_path") || status=$?
check "an unsupported system is named" "$status $(echo "$out" | grep -c 'no release for Plan9 on mips')" "1 1"

if [ "$failures" -ne 0 ]; then
	printf '%s check(s) failed\n' "$failures"
	exit 1
fi
