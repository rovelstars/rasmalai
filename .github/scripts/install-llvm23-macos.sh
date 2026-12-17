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
for attempt in 1 2 3 4; do
	if curl -fsSL --retry 2 --retry-delay 3 --retry-all-errors "$url" -o "$installer"; then
		break
	fi
	if [ "$attempt" -eq 4 ]; then
		GH_TOKEN="${GH_TOKEN:-${GITHUB_TOKEN:-}}" gh release download "v${macports_version}" \
			--repo macports/macports-base --pattern "$pkg" --dir "$RUNNER_TEMP" --clobber
	fi
	sleep $((attempt * 5))
done
actual="$(shasum -a 256 "$installer" | cut -d' ' -f1)"
if [ "$actual" != "$sha" ]; then
	echo "install-llvm23-macos: bad MacPorts package checksum ($actual)" >&2
	exit 1
fi
sudo installer -pkg "$installer" -target /

sync_ok=0
for attempt in 1 2 3 4; do
	sudo /opt/local/bin/port -N selfupdate && { sync_ok=1; break; }
	sleep $((attempt * 10))
done
if [ "$sync_ok" -ne 1 ]; then
	echo "install-llvm23-macos: MacPorts ports tree sync failed after retries" >&2
	exit 1
fi
# -b keeps the job on prebuilt archives; a missing archive fails loudly
# instead of turning the CI leg into a multi-hour LLVM source build.
install_ok=0
for attempt in 1 2 3; do
	sudo /opt/local/bin/port -b install llvm-23 && { install_ok=1; break; }
	sleep $((attempt * 15))
done
if [ "$install_ok" -ne 1 ]; then
	echo "install-llvm23-macos: failed to install llvm-23 after retries" >&2
	exit 1
fi

prefix=/opt/local/libexec/llvm-23
installed="$("$prefix/bin/llvm-config" --version | cut -d. -f1)"
if [ "$installed" != 23 ]; then
	echo "install-llvm23-macos: expected LLVM 23, got $installed" >&2
	exit 1
fi
echo "LLVM_SYS_231_PREFIX=$prefix" >> "$GITHUB_ENV"
echo "LIBRARY_PATH=/opt/local/lib${LIBRARY_PATH:+:$LIBRARY_PATH}" >> "$GITHUB_ENV"
echo "$prefix/bin" >> "$GITHUB_PATH"
