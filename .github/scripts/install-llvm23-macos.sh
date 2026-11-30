#!/usr/bin/env bash
set -euo pipefail

# Homebrew has no versioned llvm@23 formula. MacPorts keeps llvm-23 as a
# distinct port and publishes binary archives for both macOS runner images,
# so install that rather than tracking Homebrew's floating `llvm` formula.
macports_version=2.12.7
case "$(sw_vers -productVersion | cut -d. -f1)" in
	15)
		pkg=MacPorts-${macports_version}-15-Sequoia.pkg
		sha=87b2e87ed7adc4aca947b42eb7ff991614cc0edfccb486237f2bbc75f28aae63
		;;
	26)
		pkg=MacPorts-${macports_version}-26-Tahoe.pkg
		sha=588f14ccd3c6199559a070a80e6cddd6871721a08cc434775bf54378fd667910
		;;
	*)
		echo "install-llvm23-macos: no MacPorts package for $(sw_vers -productVersion)" >&2
		exit 1
		;;
esac

url="https://github.com/macports/macports-base/releases/download/v${macports_version}/${pkg}"
installer="$RUNNER_TEMP/${pkg}"
curl -fsSL "$url" -o "$installer"
actual="$(shasum -a 256 "$installer" | cut -d' ' -f1)"
if [ "$actual" != "$sha" ]; then
	echo "install-llvm23-macos: bad MacPorts package checksum ($actual)" >&2
	exit 1
fi
sudo installer -pkg "$installer" -target /

sudo /opt/local/bin/port -N selfupdate
# -b keeps the job on prebuilt archives; a missing archive fails loudly
# instead of turning the CI leg into a multi-hour LLVM source build.
sudo /opt/local/bin/port -b install llvm-23

prefix=/opt/local/libexec/llvm-23
installed="$("$prefix/bin/llvm-config" --version | cut -d. -f1)"
if [ "$installed" != 23 ]; then
	echo "install-llvm23-macos: expected LLVM 23, got $installed" >&2
	exit 1
fi
echo "LLVM_SYS_231_PREFIX=$prefix" >> "$GITHUB_ENV"
echo "LIBRARY_PATH=/opt/local/lib${LIBRARY_PATH:+:$LIBRARY_PATH}" >> "$GITHUB_ENV"
echo "$prefix/bin" >> "$GITHUB_PATH"
