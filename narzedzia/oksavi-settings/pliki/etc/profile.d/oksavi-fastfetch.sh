if [[ $- == *i* ]] && [[ -z "${OKSAVI_FASTFETCH_SHOWN:-}" ]]; then
    if [[ "$(tty 2>/dev/null)" != "/dev/tty1" ]] && command -v fastfetch >/dev/null 2>&1; then
        export OKSAVI_FASTFETCH_SHOWN=1
        fastfetch
    fi
fi
