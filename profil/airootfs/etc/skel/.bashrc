[[ $- != *i* ]] && return

alias ls='ls --color=auto'
alias grep='grep --color=auto'
PS1='\[\033[01;32m\]\u@\h\[\033[00m\]:\[\033[01;34m\]\w\[\033[00m\]\$ '

if [[ -z "${OKSAVI_FASTFETCH_SHOWN:-}" ]] && [[ "$(tty 2>/dev/null)" != "/dev/tty1" ]] && command -v fastfetch >/dev/null 2>&1; then
    export OKSAVI_FASTFETCH_SHOWN=1
    fastfetch
fi
