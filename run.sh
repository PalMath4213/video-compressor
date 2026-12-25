#!/bin/bash
here="$(dirname "$(readlink -f "$0")")"
python="$here/.venv/bin/python"
[ -x "$python" ] || python=/usr/bin/python3
[ -x "$python" ] || python=python3
if ! "$python" -c "import PySide6" 2>/dev/null; then
    message="PySide6 is missing. See the Install section of the README."
    echo "$message" >&2
    command -v kdialog >/dev/null && kdialog --error "$message"
    exit 1
fi
exec "$python" "$here/compressor.py" "$@"
