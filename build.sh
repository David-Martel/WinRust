#!/bin/sh
# build.ps1 for Git Bash: ./build.sh check -p topbar
ps=$(command -v pwsh || command -v powershell) || { echo 'PowerShell not found' >&2; exit 1; }
exec "$ps" -NoProfile -ExecutionPolicy Bypass -File "$(dirname "$0")/build.ps1" "$@"
