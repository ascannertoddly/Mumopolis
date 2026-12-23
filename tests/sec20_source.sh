#!/usr/bin/env bash
# SEC-20, quick form: every place where upstream Mumble calls its own services
# stays disabled. The full check is sec20_idle_capture.sh.
set -euo pipefail
cd "$(dirname "$0")/.."
status=0

guarded() { # guarded <file> <function>
	# The first line of the function body, after our comment, must be the guard.
	if ! grep -A3 -F "$2(" "$1" | grep -q '^#ifdef MUMOPOLIS_UPSTREAM_SERVICES$'; then
		echo "FAIL: SEC-20, $2 in $1 is not disabled" >&2
		status=1
	fi
}
guarded mumble/src/mumble/WebFetch.cpp 'void WebFetch::fetch'
guarded mumble/src/mumble/Usage.cpp 'void Usage::registerUsage'
guarded mumble/src/mumble/PluginUpdater.cpp 'void PluginUpdater::checkForUpdates'
guarded mumble/src/murmur/Register.cpp 'void Server::update'

if grep -rnE '(define[[:space:]]+|-D)MUMOPOLIS_UPSTREAM_SERVICES' --exclude-dir=3rdparty --exclude=sec20_source.sh mumble tests .github; then
	echo "FAIL: SEC-20, upstream services are switched on" >&2
	status=1
fi
grep -q 'option(crash-report .* OFF)' mumble/src/mumble/CMakeLists.txt || {
	echo "FAIL: SEC-20, crash reporting is on by default" >&2
	status=1
}
exit $status
