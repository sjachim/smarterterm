# smarterterm shell integration for zsh.
#
# smarterterm points ZDOTDIR here for the start of the shell, so nothing in your home directory
# is changed. This file puts ZDOTDIR back, reads your own start-up files as usual, and adds the
# hooks that tell the terminal about prompts, command results and the current directory.
# To turn it off, set "shellIntegration": false in the profile.

if [[ -n "${SMARTERTERM_ZDOTDIR+set}" ]]; then
    ZDOTDIR=$SMARTERTERM_ZDOTDIR
    unset SMARTERTERM_ZDOTDIR
else
    unset ZDOTDIR
fi
# Your own .zshenv; zsh reads the rest (.zprofile, .zshrc, .zlogin) from the restored place itself.
if [[ -r "${ZDOTDIR:-$HOME}/.zshenv" ]]; then
    source "${ZDOTDIR:-$HOME}/.zshenv"
fi

if [[ -o interactive && -z "${__st_integrated:-}" ]]; then
    __st_integrated=1
    __st_ran=

    __st_precmd() {
        local st=$?
        if [[ -n "$__st_ran" ]]; then
            print -n "\e]133;D;${st}\a"
            __st_ran=
        fi
        # Working directory, percent-encoded. In the C locale a string is bytes, which is what
        # gets encoded: without it "ż" would come out as %17C.
        local LC_ALL=C
        local dir=$PWD encoded= char i
        for ((i = 1; i <= ${#dir}; i++)); do
            char=$dir[i]
            if [[ "$char" == [a-zA-Z0-9/._~-] ]]; then
                encoded+=$char
            else
                encoded+=$(printf '%%%02X' "'$char")
            fi
        done
        print -n "\e]7;file://${HOST:-localhost}${encoded}\a"
        print -n "\e]133;A\a"
        # End of the prompt, where typing starts. Added here because your .zshrc, read after
        # this file, sets the prompt. %{ %} tells zsh the mark takes no room.
        if [[ "$PS1" != *$'\e]133;B\a'* ]]; then
            PS1+=$'%{\e]133;B\a%}'
        fi
    }

    __st_preexec() {
        __st_ran=1
        print -n "\e]133;C\a"
    }

    autoload -Uz add-zsh-hook
    add-zsh-hook precmd __st_precmd
    add-zsh-hook preexec __st_preexec
fi
