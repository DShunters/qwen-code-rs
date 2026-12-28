#!/bin/sh
set -eu
umask 077

config_dir="${QWEN_CONFIG_DIR:-${HOME:-/home/qwen}/.qwen}"
template="${QWEN_SETTINGS_TEMPLATE:-}"
settings="$config_dir/settings.json"

if [ ! -d "$config_dir" ]; then
    mkdir -p "$config_dir" 2>/dev/null || true
fi

if [ ! -e "$settings" ] && [ -n "$template" ] && [ -r "$template" ] \
    && [ -d "$config_dir" ] && [ -w "$config_dir" ]; then
    cp "$template" "$settings"
    chmod 600 "$settings" 2>/dev/null || true
fi

exec /usr/local/bin/qwen "$@"
