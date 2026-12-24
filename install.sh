#!/bin/sh
# Installs openclank from a release: picks this system's archive, checks it
# against the release's SHA256SUMS, and puts openclank in ~/.local/bin.
#
#   curl -fsSL https://openclank.ai/install.sh | sh
#
# OPENCLANK_INSTALL_DIR  installs somewhere else
# OPENCLANK_VERSION      installs that release, such as 1.0.0, not the latest
# OPENCLANK_DOWNLOAD_URL fetches the archives and SHA256SUMS from that address
#
# Running it again updates. The new binary replaces the old one only once its
# sum matches, so a failed update leaves the working install in place.

set -eu

repository=https://github.com/donnyquixotic/openclank

fail() {
	printf 'openclank install: %s\n' "$1" >&2
	exit 1
}

target() {
	system=$(uname -s)
	machine=$(uname -m)
	case "$system/$machine" in
	Linux/x86_64 | Linux/amd64) echo x86_64-unknown-linux-musl ;;
	Linux/aarch64 | Linux/arm64) echo aarch64-unknown-linux-musl ;;
	Darwin/arm64 | Darwin/aarch64) echo aarch64-apple-darwin ;;
	Darwin/x86_64)
		# A shell under Rosetta reports x86_64 on Apple silicon.
		if [ "$(sysctl -n sysctl.proc_translated 2>/dev/null)" = 1 ]; then
			echo aarch64-apple-darwin
		else
			echo x86_64-apple-darwin
		fi
		;;
	*) fail "there is no release for $system on $machine; build it from source with: cargo install --locked --git $repository openclank" ;;
	esac
}

# The SHA-256 of the file $1, then its name. Both tools print the same
# line, but their checking modes differ, so the caller compares the sums.
sha256() {
	if command -v sha256sum >/dev/null 2>&1; then
		sha256sum "$1"
	elif command -v shasum >/dev/null 2>&1; then
		shasum -a 256 "$1"
	else
		fail "neither sha256sum nor shasum is installed, so the download can't be checked"
	fi
}

# The file in your home folder that bash reads in a new terminal window. Terminal
# on macOS starts a login shell, which reads only the first of these it finds, so
# a .bash_profile made here would hide your .profile.
bash_file() {
	if [ "$(uname -s)" != Darwin ]; then
		echo .bashrc
	elif [ -f "$HOME/.bash_profile" ]; then
		echo .bash_profile
	elif [ -f "$HOME/.bash_login" ]; then
		echo .bash_login
	else
		echo .profile
	fi
}

# The startup file for your shell, and the line that adds $1 to PATH there.
path_line() {
	case "${SHELL:-}" in
	*/bash) printf "echo 'export PATH=\"%s:\$PATH\"' >> ~/%s" "$1" "$(bash_file)" ;;
	*/zsh) printf "echo 'export PATH=\"%s:\$PATH\"' >> ~/.zshrc" "$1" ;;
	*/fish) printf "fish_add_path '%s'" "$1" ;;
	*) printf "echo 'export PATH=\"%s:\$PATH\"' >> ~/.profile" "$1" ;;
	esac
}

main() {
	command -v curl >/dev/null 2>&1 || fail "curl is needed to download the release"
	target=$(target)
	if [ -n "${OPENCLANK_DOWNLOAD_URL:-}" ]; then
		from=$OPENCLANK_DOWNLOAD_URL
	elif [ -n "${OPENCLANK_VERSION:-}" ]; then
		from=$repository/releases/download/v${OPENCLANK_VERSION#v}
	else
		from=$repository/releases/latest/download
	fi
	dir=${OPENCLANK_INSTALL_DIR:-$HOME/.local/bin}

	work=$(mktemp -d)
	trap 'rm -rf "$work"' EXIT
	curl -fsSL "$from/SHA256SUMS" -o "$work/SHA256SUMS" ||
		fail "can't download $from/SHA256SUMS"
	sum=$(grep -- "  openclank-[^ ]*-$target\.tar\.gz\$" "$work/SHA256SUMS") ||
		fail "the release has no archive for $target"
	archive=${sum##* }
	curl -fsSL "$from/$archive" -o "$work/$archive" ||
		fail "can't download $from/$archive"
	actual=$(sha256 "$work/$archive") || exit 1
	[ "${actual%% *}" = "${sum%% *}" ] ||
		fail "$archive doesn't match its sum in SHA256SUMS, so nothing was installed; run this again, and report it if it fails again"
	mkdir "$work/unpacked"
	tar -xzf "$work/$archive" -C "$work/unpacked"

	mkdir -p "$dir"
	cp "$work/unpacked/openclank" "$dir/.openclank.new"
	chmod 755 "$dir/.openclank.new"
	mv -f "$dir/.openclank.new" "$dir/openclank"
	printf 'Installed %s in %s\n' "$("$dir/openclank" --version)" "$dir"

	case ":${PATH:-}:" in
	*":$dir:"*) ;;
	*)
		printf '%s is not on your PATH. To add it, run:\n  %s\n' "$dir" "$(path_line "$dir")"
		printf 'It takes effect in a new terminal window.\n'
		if [ "$(uname -s)" != Darwin ] && [ "$dir" = "$HOME/.local/bin" ] && grep -qs '\.local/bin' "$HOME/.profile"; then
			printf 'Logging in again also works, since ~/.profile adds it once it exists.\n'
		fi
		;;
	esac
}

main "$@"
