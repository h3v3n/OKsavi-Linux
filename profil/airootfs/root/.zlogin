export PATH="/usr/local/bin:/usr/bin:/bin:/usr/local/sbin:/usr/sbin:/sbin"
alias oksavi-install='/usr/local/bin/oksavi-install'
alias oksavi-wifi='/usr/local/bin/oksavi-wifi'

if grep -Fqa 'accessibility=' /proc/cmdline &> /dev/null; then
    setopt SINGLE_LINE_ZLE
fi

dmesg -D &> /dev/null || true
loadkeys pl &> /dev/null || true
setfont lat2-16 &> /dev/null || true
rfkill unblock all &> /dev/null || true

if [[ "$(tty 2>/dev/null || true)" == "/dev/tty1" ]]; then
    if [[ -x /usr/local/bin/oksavi-bootsplash ]]; then
        /usr/local/bin/oksavi-bootsplash
    fi
    clear
    G_COLOR="$(tput bold 2>/dev/null; tput setaf 2 2>/dev/null)"
    W_COLOR="$(tput bold 2>/dev/null; tput setaf 7 2>/dev/null)"
    R_COLOR="$(tput sgr0 2>/dev/null)"

    echo ""
    echo "  ${G_COLOR}==========================================================================${R_COLOR}"
    echo "   ${G_COLOR}Witaj w OKsavi Linux!${R_COLOR} - ${W_COLOR}Gotowy do prostej instalacji krok po kroku${R_COLOR}"
    echo "  ${G_COLOR}==========================================================================${R_COLOR}"
    echo ""
    echo "   ${G_COLOR}1. Chcesz polaczyc sie z domowym Wi-Fi?${R_COLOR}"
    echo "      Wpisz na klawiaturze:   ${W_COLOR}oksavi-wifi${R_COLOR}   i nacisnij Enter"
    echo ""
    echo "   ${G_COLOR}2. Chcesz sprawdzic, czy Internet juz dziala?${R_COLOR}"
    echo "      Wpisz na klawiaturze:   ${W_COLOR}ping -c 4 google.com${R_COLOR}   i nacisnij Enter"
    echo ""
    echo "   ${G_COLOR}3. Chcesz zainstalowac system na swoim komputerze?${R_COLOR}"
    echo "      Wpisz na klawiaturze:   ${W_COLOR}oksavi-install${R_COLOR}   i nacisnij Enter"
    echo "      (Pulpitem systemu jest KDE Plasma - instalator poprowadzi Cie krok po kroku)"
    echo ""
    echo "  ${G_COLOR}==========================================================================${R_COLOR}"
    echo ""
fi

if [[ -x ~/.automated_script.sh ]]; then
    ~/.automated_script.sh
fi
